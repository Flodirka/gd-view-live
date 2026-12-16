'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const path = require('node:path');
const { report, delivery } = require('./diagnostics-report');

test('distinguish a missing tail, a duplicate, and an out-of-order delivery', () => {
    const row = (source, sequence) => ({ source, sequence, relay_latency_us: source * sequence });
    const data = [row(1, 1), row(2, 1), row(1, 2), row(2, 2)];
    const clean = delivery(data, 2);
    assert.ok(clean.ok);
    assert.match(delivery([data[1], data[0]], 1).summary, /reordered 1/);
    assert.match(clean.summary, /4 unique samples, p50 2, p95 4, p99 4/);
    const bad = delivery([data[1], data[2], data[0], data[1]], 2);
    assert.equal(bad.ok, false);
    assert.match(bad.summary, /lost 1, duplicates 1, reordered 1/);
    assert.match(delivery([], 2).summary, /lost 4,.*\n.*p50 unavailable/);
});

test('report relay failure and avoid attributing combined totals to the last mode', () => {
    const summary = report([{ version: 2, build: 'test', elapsed_ms: 0, hub_available: false,
        relay_start_error: 'port_in_use', counts: { sources: [{ number: 1, mode: 'api',
            mode_attribution: 'mixed', mode_changes: 1, hub: {}, recovery: {} }] } }]);
    assert.match(summary, /Hub unavailable, relay error port_in_use/);
    assert.match(summary, /totals for mixed/);
    assert.doesNotMatch(summary, /totals for api/);
});

test('relay command reads mixed fixture output and signals a delivery mismatch', () => {
    const script = path.join(__dirname, 'diagnostics-report.js');
    const first = JSON.stringify({ source: 1, sequence: 1, relay_latency_us: 8 });
    const second = JSON.stringify({ source: 2, sequence: 1, relay_latency_us: 12 });
    const run = rows => spawnSync(process.execPath, [script, '--relay', '1'], {
        input: ['running 1 test', ...rows, 'test result: ok'].join('\r\n'),
        encoding: 'utf8'
    });

    const clean = run([first, second]);
    assert.equal(clean.status, 0, clean.stderr);
    assert.match(clean.stdout, /lost 0, duplicates 0, reordered 0/);
    assert.match(clean.stdout, /2 unique samples, p50 8, p95 12, p99 12/);

    const broken = run([second, second]);
    assert.equal(broken.status, 1, broken.stderr);
    assert.match(broken.stdout, /lost 1, duplicates 1, reordered 0/);
});

function runSustainedRelay(expected, summary, processSamples) {
    const script = path.join(__dirname, 'diagnostics-report.js');
    return spawnSync(process.execPath, [script, '--relay', String(expected)], {
        input: ['running 1 test', JSON.stringify({ relay_delivery: cleanRelay, ...summary }),
            JSON.stringify({ process_samples: processSamples }),
            'test diagnostics::regression::two_source_capture_sustained ... ok',
            'test result: ok'].join('\r\n'),
        encoding: 'utf8'
    });
}

const cleanRelay = {
    expected: 30000, received: 30000, lost: 0, duplicates: 0, reordered: 0,
    wrong_fields: 0, unexpected: 0, end_seen: true, first_mismatch: null
};

test('relay command summarizes the sustained fixture and checks its sample count', () => {
    const summary = {
        build: '0.3.0', revision: '6faaa93', machine: { available_logical_cpus: 8 },
        diagnostics_enabled: true, elapsed_ms: 600000, messages_per_second: 50,
        relay_latency_us: { count: 30000, p50: 18, p95: 45, p99: 80 },
        recorder_samples: 2, sources: [{ number: 1 }, { number: 2 }]
    };
    const processSamples = [
        { elapsed_ms: 0, current_process: { private_bytes: 10485760 } },
        { elapsed_ms: 600000, current_process: { private_bytes: 12582912 } }
    ];

    const clean = runSustainedRelay(15000, summary, processSamples);
    const mismatch = runSustainedRelay(15001, summary, processSamples);
    assert.equal(clean.status, 0, clean.stderr);
    assert.match(clean.stdout, /30000[^\n]*samples|samples[^\n]*30000/i);
    assert.match(clean.stdout, /p50 18, p95 45, p99 80/);
    assert.match(clean.stdout, /lost 0, duplicates 0, reordered 0/);
    assert.equal(mismatch.status, 1, mismatch.stderr);
    assert.match(mismatch.stdout + mismatch.stderr, /30002/);
});

test('sustained relay rejects malformed evidence and recorded delivery faults', () => {
    const summary = {
        build: '0.3.0', diagnostics_enabled: true, elapsed_ms: 600000, messages_per_second: 50,
        relay_latency_us: { count: 30000, p50: 18, p95: 45, p99: 80 }, recorder_samples: 1
    };
    const samples = [{ elapsed_ms: 0, current_process: { private_bytes: 10485760 } }];
    const fault = runSustainedRelay(15000, {
        ...summary, relay_delivery: { ...cleanRelay, lost: 1, duplicates: 1, reordered: 1 }
    }, samples);
    assert.equal(fault.status, 1, fault.stdout);
    assert.match(fault.stdout, /lost 1, duplicates 1, reordered 1/);
    for (const result of [
        runSustainedRelay(15000, { ...summary, relay_delivery: undefined }, samples),
        runSustainedRelay(15000, { ...summary, relay_latency_us: { ...summary.relay_latency_us, p50: 81 } }, samples),
        runSustainedRelay(15000, summary, [{}])
    ]) {
        assert.equal(result.status, 1, result.stdout);
        assert.match(result.stderr, /Invalid sustained relay samples/);
    }
});

test('relay command reports the failed fixture distribution and exits unsuccessfully', () => {
    const script = path.join(__dirname, 'diagnostics-report.js');
    const row = {
        status: 'delivery_failed',
        relay_delivery: {
            ...cleanRelay, received: 29999, lost: 1,
            first_mismatch: { expected_id: 19999, received_id: 20000 }
        },
        relay_latency_us: { count: 29999, p50: 18, p95: 45, p99: 80 }
    };
    const result = spawnSync(process.execPath, [script, '--relay', '15000'], {
        input: JSON.stringify(row), encoding: 'utf8'
    });
    assert.equal(result.status, 1, result.stdout);
    assert.equal(result.stderr, '');
    assert.match(result.stdout, /29999 of 30000, lost 1/);
    assert.match(result.stdout, /first mismatch.*19999.*20000/i);
});

test('relay command requires recorder samples only when diagnostics are enabled', () => {
    const summary = {
        build: '0.3.0', revision: '6faaa93', machine: null,
        elapsed_ms: 600000, messages_per_second: 50,
        relay_latency_us: { count: 30000, p50: 18, p95: 45, p99: 80 },
        recorder_samples: 0, sources: []
    };
    const enabledEmpty = runSustainedRelay(15000, { ...summary, diagnostics_enabled: true }, []);
    const disabled = runSustainedRelay(15000, { ...summary, diagnostics_enabled: false }, []);
    const processSamples = Array.from({ length: 41 }, (_, index) => ({
        elapsed_ms: index * 15000, current_process: { private_bytes: 10485760 }
    }));
    const enabled = runSustainedRelay(15000, {
        ...summary, diagnostics_enabled: true, recorder_samples: processSamples.length
    }, processSamples);

    assert.equal(enabledEmpty.status, 1, enabledEmpty.stdout);
    assert.equal(disabled.status, 0, disabled.stderr);
    assert.equal(enabled.status, 0, enabled.stderr);
    assert.match(disabled.stdout, /(?:diagnostics|recording)[^\n]*disabled/i);
    assert.match(enabled.stdout, /(?:diagnostics|recording)[^\n]*enabled/i);
    for (const { stdout } of [disabled, enabled]) {
        assert.match(stdout, /\b0\.3\.0\b/);
        assert.match(stdout, /\b6faaa93\b/);
        assert.match(stdout, /\b50(?:\.0+)?\s+messages(?:\/s| per second)\b/i);
    }
});

test('memory growth uses time order and missing samples stay unavailable', () => {
    function sample(mib) {
        return { version: 2, build: 'test', elapsed_ms: 0, counts: { sources: [] },
            current_process: { private_bytes: mib * 1048576 } };
    }
    const result = report([5, 1, 7, 3].map(sample));
    assert.match(result, /median 4.000, peak 7.000, growth -2.000/);
    assert.match(report([sample(1)]), /growth unavailable/);
    assert.throws(() => report([]));
});

test('a connected source can publish while the session is idle', () => {
    const result = report([{
        version: 2, build: 'test', elapsed_ms: 15000, current_process: { private_bytes: 1048576 },
        counts: { session: 'idle', sources: [{ ...sourceWithFailures, state: 'connected' }] }
    }]);
    assert.match(result, /App \(session idle\) private MiB/);
    assert.doesNotMatch(result, /App \(idle\)/);
});

test('report keeps overall memory totals and groups only observed session states', () => {
    const sample = (session, mib) => ({
        version: 2, build: 'test', elapsed_ms: 0, counts: { session, sources: [] },
        current_process: { private_bytes: mib * 1048576 }
    });
    const result = report([
        sample('idle', 4), sample('running', 12), sample(null, 20),
        sample('running', 8), sample('idle', 6)
    ]);
    assert.match(result, /App private MiB[^\n]*median 8\.000, peak 20\.000, growth 2\.000 \(5 samples\)/);
    assert.match(result, /\bidle\b[^\n]*median 5\.000, peak 6\.000, growth 2\.000 \(2 samples\)/i);
    assert.match(result, /\brunning\b[^\n]*median 10\.000, peak 12\.000, growth -4\.000 \(2 samples\)/i);
    assert.doesNotMatch(result, /\b(?:source setup|overlay|recovery)\b/i);
});

const sourceWithFailures = {
    number: 2, state: 'reconnecting', mode: 'api', mode_attribution: 'single_observed_mode',
    mode_changes: 0, starts: 3, startup: { count: 2, total_ms: 88, max_ms: 57 },
    published: 12, disconnects: 2, recovery: { count: 1, total_ms: 41, max_ms: 41 },
    connections: [{ available: true, unavailable_events: 2, recovery: { count: 2, total_ms: 107, max_ms: 68 } }],
    other_connection_events: 1,
    errors_by_code: { source_missing: 2, connection_lost: 1, fixture_private_error_code: 3 }, other_errors: 1,
    hub: {
        ingress_payloads: 13, unpublished_payloads: 1, relay_enqueued: 12,
        attempted_sends: 4, completed_sends: 2, failed_sends: 2, accepted_parts: 3, attempted_parts: 5
    },
    channel: 'fixture-private-channel', chat_text: 'fixture-private-message',
    token: 'fixture-private-token', cookie: 'fixture-private-cookie',
    url: 'https://example.invalid/fixture-private-url'
};

function assertSourceDetails(output) {
    assert.doesNotMatch(output, /fixture-private-/);
    assert.doesNotMatch(output, /fixture_private_error_code/);
    assert.match(output, /\bstarts\s+3\b/i);
    assert.match(output, /startup[^\n]*\b88\b/i);
    assert.match(output, /Connection 1 available[^\n]*\b107\b/);
    assert.match(output, /Other connection events 1\b/);
    assert.match(output, /\bsource_missing\b\s*[:=]?\s*2\b/);
    assert.match(output, /\bconnection_lost\b\s*[:=]?\s*1\b/);
    assert.match(output, /\bother errors\s+1\b/);
}

test('recording report retains source startup, connection recovery and coded errors', () => {
    const result = report([{
        version: 2, build: 'test', elapsed_ms: 15000, finished: true, hub_available: true,
        hub_source_limit_events: 0, hub_rows_omitted: 0,
        counts: {
            session: 'running', sources: [sourceWithFailures],
            missed_core_events: 0, missed_hub_events: 0, source_limit_events: 0
        }
    }]);

    assert.match(result, /Ingress 13, unpublished 1, published 12, relay enqueued 12/);
    assert.match(result, /Sends attempted 4, completed 2, failed 2, accepted parts 3\/5/);
    assert.match(result, /Disconnects 2, recoveries 1, recovery ms total 41/);
    assertSourceDetails(result);
});

test('sustained relay report retains startup, EventSub recovery and coded errors', () => {
    const result = runSustainedRelay(15000, {
        build: '0.3.0', diagnostics_enabled: true, elapsed_ms: 600000, messages_per_second: 50,
        relay_latency_us: { count: 30000, p50: 18, p95: 45, p99: 80 },
        recorder_samples: 41, sources: [sourceWithFailures]
    }, Array.from({ length: 41 }, (_, index) => ({
        elapsed_ms: index * 15000, current_process: { private_bytes: 10485760 }
    })));

    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /disconnects 2, recoveries 1, recovery ms total 41/i);
    assert.match(result.stdout, /sends attempted 4, sends completed 2, sends failed 2/i);
    assertSourceDetails(result.stdout);
});

test('a recording that reached the file limit says when its periodic samples stopped', () => {
    const row = (elapsed_ms, finished) => ({ version: 2, build: 'test', elapsed_ms, finished, limit: finished,
        hub_available: true, counts: { sources: [] } });
    const result = report([row(0, false), row(15000, false), row(90000, true)]);
    assert.match(result, /3 samples over 90000 ms, shutdown, periodic samples stopped at the file limit after 15000 ms/);
});
