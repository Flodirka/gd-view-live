//! gdv-diagnostics-report: reads the test-build recorder's JSON lines and
//! prints a short report; no profile or network access.
//!
//!   gdv-diagnostics-report <recording.jsonl>
//!   gdv-diagnostics-report --relay <messages per source>   (rows on stdin)
//!
//! `--relay` checks the output of the two-source regression fixture
//! (`diagnostics::regression`): raw relay rows, the sustained summary or the
//! failed-delivery row. It exits with 1 when the delivery is not clean.

use gdv_core::CoreErrorCode;
use serde_json::Value;
use std::io::Read;

const MIB: f64 = 1_048_576.0;
const RELAY_FAULTS: [&str; 5] = [
    "lost",
    "duplicates",
    "reordered",
    "wrong_fields",
    "unexpected",
];

/// A value as the report prints it; a missing value is `unavailable`.
fn text(value: &Value) -> String {
    match value {
        Value::Null => "unavailable".into(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => {
                format!("{}", float as i64)
            }
            _ => number.to_string(),
        },
        other => other.to_string(),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

fn finite(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}

/// A whole number from 0 to 2^53 - 1.
fn count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0 && number <= 9_007_199_254_740_991.0)
        .then_some(number as u64)
}

fn known_code(code: &str) -> bool {
    CoreErrorCode::from_name(code).is_some()
}

fn duration(label: &str, sample: &Value) -> String {
    let fields: Vec<String> = [
        ("count", "count"),
        ("ms total", "total_ms"),
        ("max", "max_ms"),
        ("last", "last_ms"),
    ]
    .iter()
    .filter(|(_, key)| finite(&sample[*key]).is_some())
    .map(|(name, key)| format!("{name} {}", text(&sample[*key])))
    .collect();
    if fields.is_empty() {
        String::new()
    } else {
        format!("{label} {}", fields.join(", "))
    }
}

fn source_details(source: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let hub = &source["hub"];
    if let (Some(rows), Some(retries)) = (hub["window_rows"].as_u64(), hub["retries"].as_u64()) {
        lines.push(format!("  Window rows {rows}, retries {retries}"));
    }
    let startup = duration("startup", &source["startup"]);
    if finite(&source["starts"]).is_some() {
        let startup = if startup.is_empty() {
            String::new()
        } else {
            format!(", {startup}")
        };
        lines.push(format!("  Starts {}{startup}", text(&source["starts"])));
    }
    for (index, connection) in source["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let status = match connection["available"] {
            Value::Bool(true) => "available",
            Value::Bool(false) => "unavailable",
            _ => "status unknown",
        };
        let mut fields = vec![format!("Connection {} {status}", index + 1)];
        if finite(&connection["unavailable_events"]).is_some() {
            fields.push(format!(
                "unavailable events {}",
                text(&connection["unavailable_events"])
            ));
        }
        let recovery = duration("recovery", &connection["recovery"]);
        if !recovery.is_empty() {
            fields.push(recovery);
        }
        lines.push(format!("  {}", fields.join(", ")));
    }
    if finite(&source["other_connection_events"]).is_some_and(|n| n > 0.0) {
        lines.push(format!(
            "  Other connection events {}",
            text(&source["other_connection_events"])
        ));
    }
    let mut errors: Vec<String> = source["errors_by_code"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(code, value)| known_code(code) && finite(value).is_some())
        .map(|(code, value)| format!("{code} {}", text(value)))
        .collect();
    if finite(&source["other_errors"]).is_some() {
        errors.push(format!("other errors {}", text(&source["other_errors"])));
    }
    if !errors.is_empty() {
        lines.push(format!("  Errors   {}", errors.join(", ")));
    }
    lines
}

fn private_memory<'a>(samples: impl Iterator<Item = &'a Value>, label: &str) -> String {
    let mut memory: Vec<f64> = samples
        .filter_map(|sample| finite(&sample["current_process"]["private_bytes"]))
        .collect();
    let (Some(&first), Some(&last)) = (memory.first(), memory.last()) else {
        return format!("{label} private memory unavailable");
    };
    let growth = last - first;
    memory.sort_by(f64::total_cmp);
    let mid = memory.len() / 2;
    let median = if memory.len() % 2 == 1 {
        memory[mid]
    } else {
        (memory[mid - 1] + memory[mid]) / 2.0
    };
    let mib = |value: f64| format!("{:.3}", value / MIB);
    let growth = if memory.len() > 1 {
        mib(growth)
    } else {
        "unavailable".into()
    };
    format!(
        "{label} private MiB   median {}, peak {}, growth {growth} ({} samples)",
        mib(median),
        mib(memory[memory.len() - 1]),
        memory.len()
    )
}

/// The report of a recording: one JSON object per sample, version 2.
fn report(samples: &[Value]) -> Result<String, String> {
    if samples.is_empty() || samples.iter().any(|row| row["version"] != 2) {
        return Err("Expected a nonempty version 2 recording".into());
    }
    let last = &samples[samples.len() - 1];
    let c = &last["counts"];
    let periodic = samples.iter().rfind(|row| !truthy(&row["finished"]));
    let mut status = if truthy(&last["finished"]) {
        "shutdown".to_string()
    } else {
        "incomplete".to_string()
    };
    if truthy(&last["limit"]) {
        let stopped = periodic.map_or("0".into(), |row| match &row["elapsed_ms"] {
            Value::Null => "0".into(),
            value => text(value),
        });
        status += &format!(", periodic samples stopped at the file limit after {stopped} ms");
    }
    let revision = if truthy(&last["build_id"]) {
        text(&last["build_id"])
    } else if truthy(&last["revision"]) {
        text(&last["revision"])
    } else {
        "unknown revision".into()
    };
    let relay_error = last["relay_start_error"]
        .as_str()
        .filter(|code| known_code(code))
        .map(|code| format!(", relay error {code}"))
        .unwrap_or_default();
    let mut lines = vec![
        format!("GD View Live {} ({revision})", text(&last["build"])),
        format!(
            "{} samples over {} ms, {status}",
            samples.len(),
            text(&last["elapsed_ms"])
        ),
        format!(
            "Hub {}{relay_error}",
            if truthy(&last["hub_available"]) {
                "available"
            } else {
                "unavailable"
            }
        ),
        format!(
            "Missed events   core {}, hub {}",
            text(&c["missed_core_events"]),
            text(&c["missed_hub_events"])
        ),
        format!(
            "Source limits   events {}, hub updates {}, omitted hub rows {}",
            text(&c["source_limit_events"]),
            text(&last["hub_source_limit_events"]),
            text(&last["hub_rows_omitted"])
        ),
        private_memory(samples.iter(), "App"),
    ];
    for state in ["idle", "running"] {
        let observed: Vec<&Value> = samples
            .iter()
            .filter(|sample| sample["counts"]["session"] == state)
            .collect();
        if !observed.is_empty() {
            lines.push(private_memory(
                observed.into_iter(),
                &format!("App (session {state})"),
            ));
        }
    }
    for s in c["sources"].as_array().into_iter().flatten() {
        let h = &s["hub"];
        let mode = if s["mode_attribution"] == "single_observed_mode" {
            &s["mode"]
        } else {
            &s["mode_attribution"]
        };
        let state = if truthy(&s["state"]) {
            text(&s["state"])
        } else {
            "unknown".into()
        };
        lines.push(format!(
            "Source {}   {state}, totals for {}, mode changes {}",
            text(&s["number"]),
            text(mode),
            text(&s["mode_changes"])
        ));
        lines.push(format!(
            "  Ingress {}, unpublished {}, published {}, relay enqueued {}",
            text(&h["ingress_payloads"]),
            text(&h["unpublished_payloads"]),
            text(&s["published"]),
            text(&h["relay_enqueued"])
        ));
        lines.push(format!(
            "  Sends attempted {}, completed {}, failed {}, accepted parts {}/{}",
            text(&h["attempted_sends"]),
            text(&h["completed_sends"]),
            text(&h["failed_sends"]),
            text(&h["accepted_parts"]),
            text(&h["attempted_parts"])
        ));
        lines.push(format!(
            "  Disconnects {}, recoveries {}, recovery ms total {}, max {}",
            text(&s["disconnects"]),
            text(&s["recovery"]["count"]),
            text(&s["recovery"]["total_ms"]),
            text(&s["recovery"]["max_ms"])
        ));
        lines.extend(source_details(s));
    }
    Ok(lines.join("\n"))
}

fn valid_relay(relay: &Value) -> bool {
    let counts = ["expected", "received"]
        .iter()
        .chain(RELAY_FAULTS.iter())
        .all(|key| count(&relay[*key]).is_some());
    let mismatch = match relay.get("first_mismatch") {
        Some(Value::Null) => true,
        Some(mismatch) => {
            count(&mismatch["expected_id"]).is_some() && count(&mismatch["received_id"]).is_some()
        }
        None => false,
    };
    relay.is_object() && counts && relay["end_seen"].is_boolean() && mismatch
}

fn clean_relay(relay: &Value, expected: u64) -> bool {
    count(&relay["expected"]) == Some(expected)
        && count(&relay["received"]) == Some(expected)
        && relay["end_seen"] == true
        && relay.get("first_mismatch") == Some(&Value::Null)
        && RELAY_FAULTS
            .iter()
            .all(|key| count(&relay[*key]) == Some(0))
}

fn valid_latency(latency: &Value) -> bool {
    let Some(samples) = count(&latency["count"]) else {
        return false;
    };
    let keys = ["p50", "p95", "p99"];
    if samples == 0 {
        return keys
            .iter()
            .all(|key| latency.get(*key) == Some(&Value::Null));
    }
    match keys.map(|key| count(&latency[key])) {
        [Some(p50), Some(p95), Some(p99)] => p50 <= p95 && p95 <= p99,
        _ => false,
    }
}

fn relay_details(relay: &Value, latency: &Value) -> Vec<String> {
    let mut lines = vec![
        format!(
            "Relay   received {} of {}, lost {}, duplicates {}, reordered {}, wrong fields {}, unexpected {}, end marker {}",
            text(&relay["received"]),
            text(&relay["expected"]),
            text(&relay["lost"]),
            text(&relay["duplicates"]),
            text(&relay["reordered"]),
            text(&relay["wrong_fields"]),
            text(&relay["unexpected"]),
            if relay["end_seen"] == true { "received" } else { "missing" }
        ),
        format!(
            "Capture to relay receipt (us)   {} samples, p50 {}, p95 {}, p99 {}",
            text(&latency["count"]),
            text(&latency["p50"]),
            text(&latency["p95"]),
            text(&latency["p99"])
        ),
    ];
    if truthy(&relay["first_mismatch"]) {
        lines.push(format!(
            "First mismatch   expected ID {}, received ID {}",
            text(&relay["first_mismatch"]["expected_id"]),
            text(&relay["first_mismatch"]["received_id"])
        ));
    }
    lines
}

/// The result of a relay check: clean or not, and the lines to print.
struct Delivery {
    ok: bool,
    summary: String,
}

fn sustained_delivery(rows: &[Value], expected: u64) -> Result<Delivery, String> {
    let invalid = || "Invalid sustained relay samples".to_string();
    let [run, process] = rows else {
        return Err(invalid());
    };
    let latency = &run["relay_latency_us"];
    let relay = &run["relay_delivery"];
    let sample_ok = |sample: &Value| {
        let current = sample.get("current_process");
        count(&sample["elapsed_ms"]).is_some()
            && (current == Some(&Value::Null)
                || current.and_then(|c| c.get("private_bytes")) == Some(&Value::Null)
                || current.is_some_and(|c| count(&c["private_bytes"]).is_some()))
    };
    let Some(samples) = process["process_samples"]
        .as_array()
        .filter(|samples| samples.iter().all(sample_ok))
    else {
        return Err(invalid());
    };
    if run["build"].as_str().is_none_or(str::is_empty)
        || !run["diagnostics_enabled"].is_boolean()
        || !finite(&run["elapsed_ms"]).is_some_and(|ms| ms > 0.0)
        || !finite(&run["messages_per_second"]).is_some_and(|rate| rate > 0.0)
        || count(&run["recorder_samples"]).is_none()
        || !valid_latency(latency)
        || !valid_relay(relay)
    {
        return Err(invalid());
    }
    let expected_count = expected * 2;
    let process_count = samples.len() as u64;
    let recording = run["diagnostics_enabled"] == true;
    let process_count_ok = Some(process_count) == count(&run["recorder_samples"])
        && if recording {
            process_count > 0
        } else {
            process_count == 0
        };
    let revision = if truthy(&run["revision"]) {
        text(&run["revision"])
    } else {
        "unknown revision".into()
    };
    let mut lines = vec![
        format!("GD View Live {} ({revision})", text(&run["build"])),
        format!(
            "Diagnostics {}",
            if recording { "enabled" } else { "disabled" }
        ),
        format!(
            "Workload   2 sources, {expected} messages expected per source, {} ms, {} messages/s",
            text(&run["elapsed_ms"]),
            text(&run["messages_per_second"])
        ),
    ];
    lines.extend(relay_details(relay, latency));
    lines.push(format!("Expected relay samples   {expected_count}"));
    let mismatch = if process_count_ok {
        String::new()
    } else {
        format!(
            ", expected matching counts {}",
            if recording { "above zero" } else { "of zero" }
        )
    };
    lines.push(format!(
        "Recorder process samples   {process_count}, declared {}{mismatch}",
        text(&run["recorder_samples"])
    ));
    if process_count > 0 {
        lines.push(private_memory(samples.iter(), "App"));
    }
    for source in run["sources"].as_array().into_iter().flatten() {
        let attribution = &source["mode_attribution"];
        let mode = if attribution == "single_observed_mode" || attribution.is_null() {
            &source["mode"]
        } else {
            &source["mode_attribution"]
        };
        let fields: Vec<String> = [
            ("mode", mode),
            ("published", &source["published"]),
            ("disconnects", &source["disconnects"]),
            ("recoveries", &source["recovery"]["count"]),
            ("recovery ms total", &source["recovery"]["total_ms"]),
            ("sends attempted", &source["hub"]["attempted_sends"]),
            ("sends completed", &source["hub"]["completed_sends"]),
            ("sends failed", &source["hub"]["failed_sends"]),
        ]
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(label, value)| format!("{label} {}", text(value)))
        .collect();
        if !fields.is_empty() {
            lines.push(format!(
                "Source {}   {}",
                text(&source["number"]),
                fields.join(", ")
            ));
        }
        lines.extend(source_details(source));
    }
    Ok(Delivery {
        ok: clean_relay(relay, expected_count)
            && count(&latency["count"]) == Some(expected_count)
            && process_count_ok,
        summary: lines.join("\n"),
    })
}

/// Check the relay rows of the numbered two-source fixture: raw rows, the
/// sustained summary or the failed-delivery row.
fn delivery(rows: &[Value], expected: Option<u64>) -> Result<Delivery, String> {
    let expected = expected
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
        .ok_or("Expected messages per source required")?;
    let first = rows.first().unwrap_or(&Value::Null);
    if first["status"] == "delivery_failed" {
        let (relay, latency) = (&first["relay_delivery"], &first["relay_latency_us"]);
        if rows.len() != 1
            || !valid_relay(relay)
            || !valid_latency(latency)
            || count(&relay["expected"]) != Some(2 * expected)
            || clean_relay(relay, 2 * expected)
        {
            return Err("Invalid failed relay samples".into());
        }
        return Ok(Delivery {
            ok: false,
            summary: relay_details(relay, latency).join("\n"),
        });
    }
    if first["relay_latency_us"].is_object() {
        return sustained_delivery(rows, expected);
    }
    let mut seen = [
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    ];
    let mut highest = 0;
    let mut times: Vec<f64> = Vec::new();
    let (mut duplicates, mut reordered) = (0, 0);
    for row in rows {
        let source = count(&row["source"]).filter(|s| *s == 1 || *s == 2);
        let sequence = count(&row["sequence"]).filter(|s| (1..=expected).contains(s));
        let us = finite(&row["relay_latency_us"]).filter(|us| *us >= 0.0);
        let (Some(source), Some(sequence), Some(us)) = (source, sequence, us) else {
            return Err("Invalid relay sample".into());
        };
        if !seen[source as usize - 1].insert(sequence) {
            duplicates += 1;
            continue;
        }
        let ordinal = 2 * (sequence - 1) + source;
        if ordinal < highest {
            reordered += 1;
        }
        highest = highest.max(ordinal);
        times.push(us);
    }
    times.sort_by(f64::total_cmp);
    let lost = 2 * expected - times.len() as u64;
    let percentile = |p: f64| {
        let rank = (times.len() as f64 * p / 100.0).ceil() as usize;
        rank.checked_sub(1)
            .and_then(|index| times.get(index))
            .map_or("unavailable".into(), |us| text(&Value::from(*us)))
    };
    Ok(Delivery {
        ok: lost == 0 && duplicates == 0 && reordered == 0,
        summary: format!(
            "Relay   lost {lost}, duplicates {duplicates}, reordered {reordered}\nCapture to relay receipt (us)   {} unique samples, p50 {}, p95 {}, p99 {}",
            times.len(),
            percentile(50.0),
            percentile(95.0),
            percentile(99.0)
        ),
    })
}

fn parse_rows<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Vec<Value>, String> {
    lines
        .map(|line| serde_json::from_str(line).map_err(|error| format!("{error}: {line}")))
        .collect()
}

/// The command: exit code, standard output, standard error.
fn run(args: &[String], stdin: &mut dyn Read) -> (i32, String, String) {
    let result = match args {
        [flag, expected] if flag == "--relay" => {
            let mut input = String::new();
            stdin
                .read_to_string(&mut input)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    let rows = parse_rows(input.lines().filter(|line| line.starts_with('{')))?;
                    delivery(&rows, expected.trim().parse().ok())
                })
        }
        [path] if !path.starts_with('-') => std::fs::read_to_string(path)
            .map_err(|error| format!("{path}: {error}"))
            .and_then(|text| parse_rows(text.trim().lines().filter(|line| !line.is_empty())))
            .and_then(|rows| report(&rows))
            .map(|summary| Delivery { ok: true, summary }),
        _ => Err(
            "usage: gdv-diagnostics-report <recording.jsonl> | --relay <messages per source>"
                .into(),
        ),
    };
    match result {
        Ok(delivery) => (
            i32::from(!delivery.ok),
            delivery.summary + "\n",
            String::new(),
        ),
        Err(error) => (1, String::new(), format!("error: {error}\n")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (code, stdout, stderr) = run(&args, &mut std::io::stdin());
    print!("{stdout}");
    eprint!("{stderr}");
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn relay_run(expected: &str, lines: &[String]) -> (i32, String, String) {
        let input = lines.join("\r\n");
        run(&["--relay".into(), expected.into()], &mut input.as_bytes())
    }

    fn clean_relay_rows() -> Value {
        json!({
            "expected": 30000, "received": 30000, "lost": 0, "duplicates": 0, "reordered": 0,
            "wrong_fields": 0, "unexpected": 0, "end_seen": true, "first_mismatch": null
        })
    }

    fn sustained(expected: u64, summary: Value, process_samples: Value) -> (i32, String, String) {
        let mut first = json!({ "relay_delivery": clean_relay_rows() });
        for (key, value) in summary.as_object().unwrap() {
            if value.is_null() {
                first.as_object_mut().unwrap().remove(key);
            } else {
                first[key] = value.clone();
            }
        }
        relay_run(
            &expected.to_string(),
            &[
                "running 1 test".into(),
                first.to_string(),
                json!({ "process_samples": process_samples }).to_string(),
                "test diagnostics::regression::two_source_capture_sustained ... ok".into(),
                "test result: ok".into(),
            ],
        )
    }

    fn with(base: &Value, changes: Value) -> Value {
        let mut out = base.clone();
        for (key, value) in changes.as_object().unwrap() {
            out[key] = value.clone();
        }
        out
    }

    fn samples(count: usize) -> Value {
        (0..count)
            .map(|index| json!({ "elapsed_ms": index * 15000, "current_process": { "private_bytes": 10485760 } }))
            .collect()
    }

    fn source_with_failures() -> Value {
        json!({
            "number": 2, "state": "reconnecting", "mode": "api", "mode_attribution": "single_observed_mode",
            "mode_changes": 0, "starts": 3, "startup": { "count": 2, "total_ms": 88, "max_ms": 57 },
            "published": 12, "disconnects": 2, "recovery": { "count": 1, "total_ms": 41, "max_ms": 41 },
            "connections": [{ "available": true, "unavailable_events": 2, "recovery": { "count": 2, "total_ms": 107, "max_ms": 68 } }],
            "other_connection_events": 1,
            "errors_by_code": { "source_missing": 2, "connection_lost": 1, "fixture_private_error_code": 3 }, "other_errors": 1,
            "hub": {
                "ingress_payloads": 13, "unpublished_payloads": 1, "relay_enqueued": 12,
                "window_rows": 11, "retries": 4,
                "attempted_sends": 4, "completed_sends": 2, "failed_sends": 2, "accepted_parts": 3, "attempted_parts": 5
            },
            "channel": "fixture-private-channel", "chat_text": "fixture-private-message",
            "token": "fixture-private-token", "cookie": "fixture-private-cookie",
            "url": "https://example.invalid/fixture-private-url"
        })
    }

    fn assert_source_details(output: &str) {
        assert!(!output.contains("fixture-private-"), "{output}");
        assert!(!output.contains("fixture_private_error_code"), "{output}");
        assert!(output.contains("Starts 3"), "{output}");
        assert!(output.contains("Window rows 11, retries 4"), "{output}");
        assert!(output.contains("startup count 2, ms total 88"), "{output}");
        assert!(
            output.contains(
                "Connection 1 available, unavailable events 2, recovery count 2, ms total 107"
            ),
            "{output}"
        );
        assert!(output.contains("Other connection events 1"), "{output}");
        assert!(output.contains("source_missing 2"), "{output}");
        assert!(output.contains("connection_lost 1"), "{output}");
        assert!(output.contains("other errors 1"), "{output}");
    }

    fn raw(source: u64, sequence: u64) -> Value {
        json!({ "source": source, "sequence": sequence, "relay_latency_us": source * sequence })
    }

    #[test]
    fn distinguish_a_missing_tail_a_duplicate_and_an_out_of_order_delivery() {
        let data = [raw(1, 1), raw(2, 1), raw(1, 2), raw(2, 2)];
        let clean = delivery(&data, Some(2)).unwrap();
        assert!(clean.ok);
        assert!(delivery(&[data[1].clone(), data[0].clone()], Some(1))
            .unwrap()
            .summary
            .contains("reordered 1"));
        assert!(clean
            .summary
            .contains("4 unique samples, p50 2, p95 4, p99 4"));
        let bad = delivery(
            &[
                data[1].clone(),
                data[2].clone(),
                data[0].clone(),
                data[1].clone(),
            ],
            Some(2),
        )
        .unwrap();
        assert!(!bad.ok);
        assert!(bad.summary.contains("lost 1, duplicates 1, reordered 1"));
        let empty = delivery(&[], Some(2)).unwrap().summary;
        let lines: Vec<&str> = empty.lines().collect();
        assert!(
            lines[0].contains("lost 4,") && lines[1].contains("p50 unavailable"),
            "{empty}"
        );
    }

    #[test]
    fn report_identifies_the_packaged_candidate_and_reads_older_recordings() {
        let mut sample = json!({
            "version": 2, "build": "0.3.0-rc4-diagnostic",
            "build_id": "abcdef123456-modified-20261227T110000Z",
            "revision": "abcdef123456"
        });
        let summary = report(&[sample.clone()]).unwrap();
        assert!(summary.starts_with(
            "GD View Live 0.3.0-rc4-diagnostic (abcdef123456-modified-20261227T110000Z)"
        ));
        sample.as_object_mut().unwrap().remove("build_id");
        assert!(report(&[sample])
            .unwrap()
            .starts_with("GD View Live 0.3.0-rc4-diagnostic (abcdef123456)"));
    }

    #[test]
    fn report_relay_failure_and_avoid_attributing_combined_totals_to_the_last_mode() {
        let summary = report(&[json!({ "version": 2, "build": "test", "elapsed_ms": 0, "hub_available": false,
            "relay_start_error": "port_in_use", "counts": { "sources": [{ "number": 1, "mode": "api",
                "mode_attribution": "mixed", "mode_changes": 1, "hub": {}, "recovery": {} }] } })])
        .unwrap();
        assert!(
            summary.contains("Hub unavailable, relay error port_in_use"),
            "{summary}"
        );
        assert!(summary.contains("totals for mixed"));
        assert!(!summary.contains("totals for api"));
    }

    #[test]
    fn relay_command_reads_mixed_fixture_output_and_signals_a_delivery_mismatch() {
        let first = json!({ "source": 1, "sequence": 1, "relay_latency_us": 8 }).to_string();
        let second = json!({ "source": 2, "sequence": 1, "relay_latency_us": 12 }).to_string();
        let input = |rows: [&String; 2]| {
            vec![
                "running 1 test".to_string(),
                rows[0].clone(),
                rows[1].clone(),
                "test result: ok".into(),
            ]
        };
        let (code, stdout, stderr) = relay_run("1", &input([&first, &second]));
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("lost 0, duplicates 0, reordered 0"));
        assert!(stdout.contains("2 unique samples, p50 8, p95 12, p99 12"));
        let (code, stdout, stderr) = relay_run("1", &input([&second, &second]));
        assert_eq!(code, 1, "{stderr}");
        assert!(stdout.contains("lost 1, duplicates 1, reordered 0"));
    }

    #[test]
    fn relay_command_summarizes_the_sustained_fixture_and_checks_its_sample_count() {
        let summary = json!({
            "build": "0.3.0", "revision": "6faaa93", "machine": { "available_logical_cpus": 8 },
            "diagnostics_enabled": true, "elapsed_ms": 600000, "messages_per_second": 50,
            "relay_latency_us": { "count": 30000, "p50": 18, "p95": 45, "p99": 80 },
            "recorder_samples": 2, "sources": [{ "number": 1 }, { "number": 2 }]
        });
        let process = json!([
            { "elapsed_ms": 0, "current_process": { "private_bytes": 10485760 } },
            { "elapsed_ms": 600000, "current_process": { "private_bytes": 12582912 } }
        ]);
        let (code, stdout, stderr) = sustained(15000, summary.clone(), process.clone());
        assert_eq!(code, 0, "{stderr}");
        assert!(
            stdout
                .lines()
                .any(|line| line.contains("30000") && line.contains("samples")),
            "{stdout}"
        );
        assert!(stdout.contains("p50 18, p95 45, p99 80"));
        assert!(stdout.contains("lost 0, duplicates 0, reordered 0"));
        let (code, stdout, stderr) = sustained(15001, summary, process);
        assert_eq!(code, 1, "{stderr}");
        assert!((stdout + &stderr).contains("30002"));
    }

    #[test]
    fn sustained_relay_rejects_malformed_evidence_and_recorded_delivery_faults() {
        let summary = json!({
            "build": "0.3.0", "diagnostics_enabled": true, "elapsed_ms": 600000, "messages_per_second": 50,
            "relay_latency_us": { "count": 30000, "p50": 18, "p95": 45, "p99": 80 }, "recorder_samples": 1
        });
        let one = json!([{ "elapsed_ms": 0, "current_process": { "private_bytes": 10485760 } }]);
        let faulty = with(
            &clean_relay_rows(),
            json!({ "lost": 1, "duplicates": 1, "reordered": 1 }),
        );
        let (code, stdout, _) = sustained(
            15000,
            with(&summary, json!({ "relay_delivery": faulty })),
            one.clone(),
        );
        assert_eq!(code, 1, "{stdout}");
        assert!(stdout.contains("lost 1, duplicates 1, reordered 1"));
        for (code, stdout, stderr) in [
            sustained(
                15000,
                with(&summary, json!({ "relay_delivery": null })),
                one.clone(),
            ),
            sustained(
                15000,
                with(
                    &summary,
                    json!({ "relay_latency_us": { "count": 30000, "p50": 81, "p95": 45, "p99": 80 } }),
                ),
                one,
            ),
            sustained(15000, summary, json!([{}])),
        ] {
            assert_eq!(code, 1, "{stdout}");
            assert!(
                stderr.contains("Invalid sustained relay samples"),
                "{stderr}"
            );
        }
    }

    #[test]
    fn relay_command_reports_the_failed_fixture_distribution_and_exits_unsuccessfully() {
        let row = json!({
            "status": "delivery_failed",
            "relay_delivery": with(&clean_relay_rows(), json!({
                "received": 29999, "lost": 1,
                "first_mismatch": { "expected_id": 19999, "received_id": 20000 }
            })),
            "relay_latency_us": { "count": 29999, "p50": 18, "p95": 45, "p99": 80 }
        });
        let (code, stdout, stderr) = relay_run("15000", &[row.to_string()]);
        assert_eq!(code, 1, "{stdout}");
        assert_eq!(stderr, "");
        assert!(stdout.contains("29999 of 30000, lost 1"));
        assert!(stdout.contains("First mismatch   expected ID 19999, received ID 20000"));
    }

    #[test]
    fn relay_command_requires_recorder_samples_only_when_diagnostics_are_enabled() {
        let summary = json!({
            "build": "0.3.0", "revision": "6faaa93", "machine": null,
            "elapsed_ms": 600000, "messages_per_second": 50,
            "relay_latency_us": { "count": 30000, "p50": 18, "p95": 45, "p99": 80 },
            "recorder_samples": 0, "sources": []
        });
        let enabled_empty = sustained(
            15000,
            with(&summary, json!({ "diagnostics_enabled": true })),
            json!([]),
        );
        let disabled = sustained(
            15000,
            with(&summary, json!({ "diagnostics_enabled": false })),
            json!([]),
        );
        let enabled = sustained(
            15000,
            with(
                &summary,
                json!({ "diagnostics_enabled": true, "recorder_samples": 41 }),
            ),
            samples(41),
        );
        assert_eq!(enabled_empty.0, 1, "{}", enabled_empty.1);
        assert_eq!(disabled.0, 0, "{}", disabled.2);
        assert_eq!(enabled.0, 0, "{}", enabled.2);
        assert!(disabled.1.contains("Diagnostics disabled"));
        assert!(enabled.1.contains("Diagnostics enabled"));
        for (_, stdout, _) in [disabled, enabled] {
            assert!(stdout.contains("0.3.0"));
            assert!(stdout.contains("6faaa93"));
            assert!(stdout.contains("50 messages/s"));
        }
    }

    fn memory_sample(mib: f64) -> Value {
        json!({ "version": 2, "build": "test", "elapsed_ms": 0, "counts": { "sources": [] },
            "current_process": { "private_bytes": mib * MIB } })
    }

    #[test]
    fn memory_growth_uses_time_order_and_missing_samples_stay_unavailable() {
        let result = report(&[5.0, 1.0, 7.0, 3.0].map(memory_sample)).unwrap();
        assert!(
            result.contains("median 4.000, peak 7.000, growth -2.000"),
            "{result}"
        );
        assert!(report(&[memory_sample(1.0)])
            .unwrap()
            .contains("growth unavailable"));
        assert!(report(&[]).is_err());
    }

    #[test]
    fn a_connected_source_can_publish_while_the_session_is_idle() {
        let result = report(&[json!({
            "version": 2, "build": "test", "elapsed_ms": 15000, "current_process": { "private_bytes": 1048576 },
            "counts": { "session": "idle", "sources": [with(&source_with_failures(), json!({ "state": "connected" }))] }
        })])
        .unwrap();
        assert!(result.contains("App (session idle) private MiB"));
        assert!(!result.contains("App (idle)"));
    }

    #[test]
    fn report_keeps_overall_memory_totals_and_groups_only_observed_session_states() {
        let sample = |session: Value, mib: f64| {
            json!({ "version": 2, "build": "test", "elapsed_ms": 0, "counts": { "session": session, "sources": [] },
                "current_process": { "private_bytes": mib * MIB } })
        };
        let result = report(&[
            sample(json!("idle"), 4.0),
            sample(json!("running"), 12.0),
            sample(Value::Null, 20.0),
            sample(json!("running"), 8.0),
            sample(json!("idle"), 6.0),
        ])
        .unwrap();
        assert!(
            result
                .contains("App private MiB   median 8.000, peak 20.000, growth 2.000 (5 samples)"),
            "{result}"
        );
        assert!(result.contains(
            "App (session idle) private MiB   median 5.000, peak 6.000, growth 2.000 (2 samples)"
        ));
        assert!(result.contains("App (session running) private MiB   median 10.000, peak 12.000, growth -4.000 (2 samples)"));
        let lower = result.to_lowercase();
        assert!(!["source setup", "overlay", "recovery"]
            .iter()
            .any(|word| lower.contains(word)));
    }

    #[test]
    fn recording_report_retains_source_startup_connection_recovery_and_coded_errors() {
        let result = report(&[json!({
            "version": 2, "build": "test", "elapsed_ms": 15000, "finished": true, "hub_available": true,
            "hub_source_limit_events": 0, "hub_rows_omitted": 0,
            "counts": {
                "session": "running", "sources": [source_with_failures()],
                "missed_core_events": 0, "missed_hub_events": 0, "source_limit_events": 0
            }
        })])
        .unwrap();
        assert!(result.contains("Ingress 13, unpublished 1, published 12, relay enqueued 12"));
        assert!(result.contains("Sends attempted 4, completed 2, failed 2, accepted parts 3/5"));
        assert!(result.contains("Disconnects 2, recoveries 1, recovery ms total 41"));
        assert_source_details(&result);
    }

    #[test]
    fn sustained_relay_report_retains_startup_eventsub_recovery_and_coded_errors() {
        let (code, stdout, stderr) = sustained(
            15000,
            json!({
                "build": "0.3.0", "diagnostics_enabled": true, "elapsed_ms": 600000, "messages_per_second": 50,
                "relay_latency_us": { "count": 30000, "p50": 18, "p95": 45, "p99": 80 },
                "recorder_samples": 41, "sources": [source_with_failures()]
            }),
            samples(41),
        );
        assert_eq!(code, 0, "{stderr}");
        assert!(
            stdout.contains("disconnects 2, recoveries 1, recovery ms total 41"),
            "{stdout}"
        );
        assert!(stdout.contains("sends attempted 4, sends completed 2, sends failed 2"));
        assert_source_details(&stdout);
    }

    #[test]
    fn a_recording_that_reached_the_file_limit_says_when_its_periodic_samples_stopped() {
        let row = |elapsed_ms: u64, finished: bool| {
            json!({ "version": 2, "build": "test", "elapsed_ms": elapsed_ms, "finished": finished, "limit": finished,
                "hub_available": true, "counts": { "sources": [] } })
        };
        let result = report(&[row(0, false), row(15000, false), row(90000, true)]).unwrap();
        assert!(result.contains(
            "3 samples over 90000 ms, shutdown, periodic samples stopped at the file limit after 15000 ms"
        ));
    }
}
