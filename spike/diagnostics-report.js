// Read the local test-build recorder's JSON lines. No profile or network access.
'use strict';

const fs = require('node:fs');
const contract = require('../contract/schema/core-handle.schema.json');
const errorCodes = new Set(contract.$defs.error_code.enum);

function duration(label, sample) {
    const fields = [
        ['count', sample?.count],
        ['ms total', sample?.total_ms],
        ['max', sample?.max_ms],
        ['last', sample?.last_ms]
    ].filter(([, value]) => Number.isFinite(value));
    return fields.length ? label + ' ' + fields.map(([name, value]) => name + ' ' + value).join(', ') : '';
}

function sourceDetails(source) {
    const lines = [];
    const startup = duration('startup', source.startup);
    if (Number.isFinite(source.starts)) {
        lines.push('  Starts ' + source.starts + (startup ? ', ' + startup : ''));
    }

    (source.connections ?? []).forEach((connection, index) => {
        const status = connection.available === true ? 'available' :
            connection.available === false ? 'unavailable' : 'status unknown';
        const fields = ['Connection ' + (index + 1) + ' ' + status];
        if (Number.isFinite(connection.unavailable_events)) {
            fields.push('unavailable events ' + connection.unavailable_events);
        }
        const recovery = duration('recovery', connection.recovery);
        if (recovery) fields.push(recovery);
        lines.push('  ' + fields.join(', '));
    });
    if (source.other_connection_events > 0) {
        lines.push('  Other connection events ' + source.other_connection_events);
    }

    const errors = Object.entries(source.errors_by_code ?? {})
        .filter(([code, count]) => errorCodes.has(code) && Number.isFinite(count))
        .map(([code, count]) => code + ' ' + count);
    if (Number.isFinite(source.other_errors)) errors.push('other errors ' + source.other_errors);
    if (errors.length) lines.push('  Errors   ' + errors.join(', '));
    return lines;
}

function privateMemory(samples, label) {
    const memory = samples.map(s => s.current_process?.private_bytes).filter(Number.isFinite);
    if (!memory.length) return label + ' private memory unavailable';

    const growth = memory.at(-1) - memory[0];
    memory.sort((a, b) => a - b);
    const mid = Math.floor(memory.length / 2);
    const median = memory.length % 2 ? memory[mid] : (memory[mid - 1] + memory[mid]) / 2;
    const mib = value => (value / 1048576).toFixed(3);
    return label + ' private MiB   median ' + mib(median) + ', peak ' + mib(memory.at(-1)) +
        ', growth ' + (memory.length > 1 ? mib(growth) : 'unavailable') + ' (' + memory.length + ' samples)';
}

function report(samples) {
    if (!samples.length || samples.some(row => row.version !== 2)) {
        throw new Error('Expected a nonempty version 2 recording');
    }
    const last = samples.at(-1);
    const c = last.counts;
    const periodic = samples.filter(row => !row.finished);
    const status = (last.finished ? 'shutdown' : 'incomplete') + (last.limit ?
        ', periodic samples stopped at the file limit after ' + (periodic.at(-1)?.elapsed_ms ?? 0) + ' ms' : '');
    const lines = [
        'GD View Live ' + last.build + ' (' + (last.revision || 'unknown revision') + ')',
        samples.length + ' samples over ' + last.elapsed_ms + ' ms, ' + status,
        'Hub ' + (last.hub_available ? 'available' : 'unavailable') +
            (errorCodes.has(last.relay_start_error) ? ', relay error ' + last.relay_start_error : ''),
        'Missed events   core ' + c.missed_core_events + ', hub ' + c.missed_hub_events,
        'Source limits   events ' + c.source_limit_events + ', hub updates ' +
            last.hub_source_limit_events + ', omitted hub rows ' + last.hub_rows_omitted,
        privateMemory(samples, 'App')
    ];
    for (const state of ['idle', 'running']) {
        const observed = samples.filter(sample => sample.counts.session === state);
        if (observed.length) lines.push(privateMemory(observed, 'App (session ' + state + ')'));
    }
    for (const s of c.sources) {
        const h = s.hub;
        lines.push(
            'Source ' + s.number + '   ' + (s.state || 'unknown') + ', totals for ' +
                (s.mode_attribution === 'single_observed_mode' ? s.mode : s.mode_attribution) +
                ', mode changes ' + s.mode_changes,
            '  Ingress ' + h.ingress_payloads + ', unpublished ' + h.unpublished_payloads +
                ', published ' + s.published + ', relay enqueued ' + h.relay_enqueued,
            '  Sends attempted ' + h.attempted_sends + ', completed ' + h.completed_sends +
                ', failed ' + h.failed_sends + ', accepted parts ' + h.accepted_parts + '/' + h.attempted_parts,
            '  Disconnects ' + s.disconnects + ', recoveries ' + s.recovery.count +
                ', recovery ms total ' + s.recovery.total_ms + ', max ' + s.recovery.max_ms,
            ...sourceDetails(s)
        );
    }
    return lines.join('\n');
}

const relayFaults = ['lost', 'duplicates', 'reordered', 'wrong_fields', 'unexpected'];
const isCount = value => Number.isSafeInteger(value) && value >= 0;

function validRelay(relay) {
    return relay && [relay.expected, relay.received, ...relayFaults.map(key => relay[key])].every(isCount) &&
        typeof relay.end_seen === 'boolean' &&
        (relay.first_mismatch === null || (isCount(relay.first_mismatch?.expected_id) &&
            isCount(relay.first_mismatch?.received_id)));
}

function cleanRelay(relay, expectedCount) {
    return relay.expected === expectedCount && relay.received === expectedCount && relay.end_seen &&
        relay.first_mismatch === null && relayFaults.every(key => relay[key] === 0);
}

function validLatency(latency) {
    if (!isCount(latency?.count)) return false;
    const percentiles = [latency.p50, latency.p95, latency.p99];
    if (latency.count === 0) return percentiles.every(value => value === null);
    return percentiles.every(isCount) && latency.p50 <= latency.p95 && latency.p95 <= latency.p99;
}

function relayDetails(relay, latency) {
    const lines = [
        'Relay   received ' + relay.received + ' of ' + relay.expected + ', lost ' + relay.lost +
            ', duplicates ' + relay.duplicates + ', reordered ' + relay.reordered +
            ', wrong fields ' + relay.wrong_fields + ', unexpected ' + relay.unexpected +
            ', end marker ' + (relay.end_seen ? 'received' : 'missing'),
        'Capture to relay receipt (us)   ' + latency.count + ' samples, p50 ' +
            (latency.p50 ?? 'unavailable') + ', p95 ' + (latency.p95 ?? 'unavailable') + ', p99 ' +
            (latency.p99 ?? 'unavailable')
    ];
    if (relay.first_mismatch) {
        lines.push('First mismatch   expected ID ' + relay.first_mismatch.expected_id +
            ', received ID ' + relay.first_mismatch.received_id);
    }
    return lines;
}

function sustainedDelivery(rows, expected) {
    const [run, process] = rows;
    const latency = run.relay_latency_us;
    const relay = run.relay_delivery;
    if (rows.length !== 2 || typeof run.build !== 'string' || !run.build ||
        typeof run.diagnostics_enabled !== 'boolean' ||
        !Number.isFinite(run.elapsed_ms) || run.elapsed_ms <= 0 ||
        !Number.isFinite(run.messages_per_second) || run.messages_per_second <= 0 ||
        !Array.isArray(process?.process_samples) ||
        process.process_samples.some(sample => !isCount(sample?.elapsed_ms) ||
            !(sample.current_process === null ||
                sample.current_process?.private_bytes === null ||
                isCount(sample.current_process?.private_bytes))) ||
        !isCount(run.recorder_samples) || !validLatency(latency) || !validRelay(relay)) {
        throw new Error('Invalid sustained relay samples');
    }

    const expectedCount = expected * 2;
    const processCount = process.process_samples.length;
    const recording = run.diagnostics_enabled;
    const processCountOk = processCount === run.recorder_samples && (recording ? processCount > 0 : processCount === 0);
    const lines = [
        'GD View Live ' + run.build + ' (' + (run.revision || 'unknown revision') + ')',
        'Diagnostics ' + (recording ? 'enabled' : 'disabled'),
        'Workload   2 sources, ' + expected + ' messages expected per source, ' +
            run.elapsed_ms + ' ms, ' + run.messages_per_second + ' messages/s',
        ...relayDetails(relay, latency),
        'Expected relay samples   ' + expectedCount,
        'Recorder process samples   ' + processCount + ', declared ' + run.recorder_samples +
            (processCountOk ? '' : ', expected matching counts ' + (recording ? 'above zero' : 'of zero'))
    ];
    if (processCount) lines.push(privateMemory(process.process_samples, 'App'));
    for (const source of run.sources ?? []) {
        const mode = source.mode_attribution === 'single_observed_mode' ? source.mode : source.mode_attribution ?? source.mode;
        const fields = [
            ['mode', mode],
            ['published', source.published],
            ['disconnects', source.disconnects],
            ['recoveries', source.recovery?.count],
            ['recovery ms total', source.recovery?.total_ms],
            ['sends attempted', source.hub?.attempted_sends],
            ['sends completed', source.hub?.completed_sends],
            ['sends failed', source.hub?.failed_sends]
        ].filter(([, value]) => value != null);
        if (fields.length) {
            lines.push('Source ' + source.number + '   ' + fields.map(([label, value]) => label + ' ' + value).join(', '));
        }
        lines.push(...sourceDetails(source));
    }
    return {
        ok: cleanRelay(relay, expectedCount) && latency.count === expectedCount && processCountOk,
        summary: lines.join('\n')
    };
}

// Read the numbered two-source fixture's raw rows or sustained summary.
function delivery(rows, expected) {
    if (!Number.isSafeInteger(expected) || expected < 1) throw new Error('Expected messages per source required');
    if (rows[0]?.status === 'delivery_failed') {
        const {relay_delivery: relay, relay_latency_us: latency} = rows[0];
        if (rows.length !== 1 || !validRelay(relay) || !validLatency(latency) ||
            relay.expected !== 2 * expected || cleanRelay(relay, 2 * expected)) {
            throw new Error('Invalid failed relay samples');
        }
        return {ok: false, summary: relayDetails(relay, latency).join('\n')};
    }
    if (rows[0]?.relay_latency_us && typeof rows[0].relay_latency_us === 'object') {
        return sustainedDelivery(rows, expected);
    }
    const sources = [new Set(), new Set()];
    let highest = 0;
    const times = [];
    let duplicates = 0, reordered = 0;
    for (const {source, sequence, relay_latency_us: us} of rows) {
        const index = source - 1;
        if (![1, 2].includes(source) || !Number.isInteger(sequence) || sequence < 1 || sequence > expected ||
            !Number.isFinite(us) || us < 0) throw new Error('Invalid relay sample');
        if (sources[index].has(sequence)) {
            duplicates++;
            continue;
        }
        sources[index].add(sequence);
        const ordinal = 2 * (sequence - 1) + source;
        if (ordinal < highest) reordered++;
        highest = Math.max(highest, ordinal);
        times.push(us);
    }
    times.sort((a, b) => a - b);
    const lost = 2 * expected - times.length;
    const percentile = p => times[Math.ceil(times.length * p / 100) - 1] ?? 'unavailable';
    return {
        ok: !lost && !duplicates && !reordered,
        summary: 'Relay   lost ' + lost + ', duplicates ' + duplicates + ', reordered ' + reordered +
            '\nCapture to relay receipt (us)   ' + times.length + ' unique samples, p50 ' +
            percentile(50) + ', p95 ' + percentile(95) + ', p99 ' + percentile(99)
    };
}

if (require.main === module && process.argv[2] === '--relay') {
    const rows = fs.readFileSync(0, 'utf8').split(/\r?\n/).filter(line => line.startsWith('{'));
    const result = delivery(rows.map(row => JSON.parse(row)), Number(process.argv[3]));
    console.log(result.summary);
    if (!result.ok) process.exitCode = 1;
} else if (require.main === module) {
    const rows = fs.readFileSync(process.argv[2], 'utf8').trim().split(/\r?\n/).filter(Boolean);
    console.log(report(rows.map(row => JSON.parse(row))));
}
module.exports = { report, delivery };
