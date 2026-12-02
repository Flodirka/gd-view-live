//! Fixture model, subset matching and step execution (T146).
//!
//! One fixture file, `contract/fixtures/<area>/<name>.json`, holds listeners,
//! settings and an ordered step list. `expect` matches a subset: every field
//! in the expected frame must be equal; extra fields in the received frame are
//! listed but do not fail; `ignore` JSON-pointer paths are not compared.

use crate::relay::{FrameRecord, Listener, ListenerSpec};
use crate::target::{println_now, ElectronTarget};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const ROOM_PLACEHOLDER: &str = "$room";
pub const ROOM2_PLACEHOLDER: &str = "$room2";

#[derive(Debug)]
pub struct Fixture {
    pub name: String,
    pub covers: Vec<String>,
    pub settings: BTreeMap<String, Value>,
    pub listeners: Vec<ListenerSpec>,
    pub steps: Vec<Step>,
    pub ignore: Vec<String>,
    pub timeout_ms: u64,
    pub path: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub enum Step {
    /// Inject a capture payload through the B2 entry (test control).
    InjectCapture {
        source: Option<String>,
        payload: Value,
    },
    /// Send a command through the B3 entry (test control).
    Command { request: Value },
    /// Send a JSON frame as a listener.
    Send { listener: String, frame: Value },
    /// Send a raw text frame as a listener (for literal payloads like `false`).
    SendText { listener: String, text: String },
    /// Wait for a frame matching a subset on one listener.
    Expect {
        listener: String,
        frame: Option<Value>,
        timeout_ms: Option<u64>,
    },
    /// Prove that no frame arrives on one listener within the wait.
    ExpectNone {
        listener: String,
        wait_ms: Option<u64>,
    },
    /// Check the `sendResponse` value of the last inject/command step.
    ExpectResponse { frame: Option<Value> },
    /// Check what the hub handed to the send route (B7 recorder).
    ExpectSend { frame: Option<Value> },
    /// Probe the platform length limit through the hub's own
    /// `limitMessageForPlatform` (the B7 send.maxLength cut). The call lands
    /// in the limit recorder, where the following `expect_limit` reads it.
    Limit { text: String, platform: String },
    /// Check a recorded platform length limit (send.maxLength cut).
    ExpectLimit {
        platform: Option<String>,
        input: Option<Value>,
        output: Option<Value>,
    },
    /// Check that N frames carry strictly increasing numeric ids.
    ExpectIncreasingId { listener: String, count: u64 },
    /// Wait without expectations (letting frames settle).
    Sleep { ms: u64 },
}

#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub missing: Vec<String>,
    pub unequal: Vec<String>,
    pub extra: Vec<String>,
}

impl Diff {
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.unequal.is_empty()
    }
    pub fn describe(&self) -> String {
        let mut lines = Vec::new();
        for path in &self.missing {
            lines.push(format!("  missing field {path}"));
        }
        for entry in &self.unequal {
            lines.push(format!("  unequal {entry}"));
        }
        lines.join("\n")
    }
}

pub struct RunResult {
    pub passed: bool,
    pub details: Vec<String>,
    pub elapsed: Duration,
}

fn fail<E: std::fmt::Display>(context: &str, error: E) -> String {
    format!("{context}: {error}")
}

/// Parse a fixture file.
pub fn parse(path: &std::path::Path) -> Result<Fixture, String> {
    let text = std::fs::read_to_string(path).map_err(|e| fail("read fixture", e))?;
    let raw: Value = serde_json::from_str(&text).map_err(|e| fail("parse fixture", e))?;
    let obj = raw
        .as_object()
        .ok_or_else(|| "fixture root is not an object".to_string())?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    let covers = obj
        .get("covers")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let settings: BTreeMap<String, Value> = obj
        .get("settings")
        .and_then(Value::as_object)
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let mut listeners = Vec::new();
    for entry in obj
        .get("listeners")
        .and_then(Value::as_array)
        .unwrap_or(&Vec::new())
    {
        let listener = entry
            .as_object()
            .ok_or_else(|| format!("{name}: listener is not an object"))?;
        let join = listener
            .get("join")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{name}: listener without join"))?
            .to_string();
        let by_path = join.starts_with("path:");
        let room = if by_path {
            join.trim_start_matches("path:").to_string()
        } else {
            join
        };
        listeners.push(ListenerSpec {
            id: listener
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("listener")
                .to_string(),
            room,
            out: listener.get("out").and_then(Value::as_i64),
            inn: listener.get("in").and_then(Value::as_i64),
            by_path,
        });
    }
    let mut steps = Vec::new();
    for (index, entry) in obj
        .get("steps")
        .and_then(Value::as_array)
        .unwrap_or(&Vec::new())
        .iter()
        .enumerate()
    {
        steps.push(parse_step(entry).map_err(|e| format!("{name} step {index}: {e}"))?);
    }
    let ignore = obj
        .get("ignore")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let timeout_ms = obj
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(2000);
    Ok(Fixture {
        name,
        covers,
        settings,
        listeners,
        steps,
        ignore,
        timeout_ms,
        path: path.to_path_buf(),
    })
}

fn one_key<'a>(
    entry: &'a Map<String, Value>,
    what: &str,
) -> Result<(&'a String, &'a Value), String> {
    if entry.len() != 1 {
        return Err(format!(
            "{what} step must have exactly one action key, has {entry:?}"
        ));
    }
    Ok(entry.iter().next().unwrap())
}

fn parse_step(entry: &Value) -> Result<Step, String> {
    let map = entry
        .as_object()
        .ok_or_else(|| "step is not an object".to_string())?;
    let (key, value) = one_key(map, "this")?;
    match key.as_str() {
        "inject_capture" => {
            if let Some(payload_obj) = value.as_object() {
                if payload_obj.len() == 2
                    && payload_obj.contains_key("source")
                    && payload_obj.contains_key("payload")
                {
                    return Ok(Step::InjectCapture {
                        source: payload_obj
                            .get("source")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        payload: payload_obj.get("payload").cloned().unwrap_or(Value::Null),
                    });
                }
            }
            Ok(Step::InjectCapture {
                source: None,
                payload: value.clone(),
            })
        }
        "command" => Ok(Step::Command {
            request: value.clone(),
        }),
        "send" => Ok(Step::Send {
            listener: value
                .get("listener")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            frame: value.get("frame").cloned().unwrap_or(Value::Null),
        }),
        "send_text" => Ok(Step::SendText {
            listener: value
                .get("listener")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            text: value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }),
        "expect" => Ok(Step::Expect {
            listener: value
                .get("listener")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            frame: value.get("frame").cloned(),
            timeout_ms: value.get("timeout_ms").and_then(Value::as_u64),
        }),
        "expect_none" => Ok(Step::ExpectNone {
            listener: value
                .get("listener")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            wait_ms: value.get("wait_ms").and_then(Value::as_u64),
        }),
        "expect_response" => Ok(Step::ExpectResponse {
            frame: value.get("frame").cloned(),
        }),
        "limit" => Ok(Step::Limit {
            text: value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            platform: value
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }),
        "expect_send" => Ok(Step::ExpectSend {
            frame: value.get("frame").cloned(),
        }),
        "expect_limit" => Ok(Step::ExpectLimit {
            platform: value
                .get("platform")
                .and_then(Value::as_str)
                .map(str::to_string),
            input: value.get("input").cloned(),
            output: value.get("output").cloned(),
        }),
        "expect_increasing_id" => Ok(Step::ExpectIncreasingId {
            listener: value
                .get("listener")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            count: value.get("count").and_then(Value::as_u64).unwrap_or(2),
        }),
        "sleep" => Ok(Step::Sleep {
            ms: value.as_u64().unwrap_or(0),
        }),
        other => Err(format!("unknown step kind '{other}'")),
    }
}

/// Replace the `$room` placeholders with the real room ids.
pub fn resolve_placeholders(value: &mut Value, room: &str, room2: &str) {
    match value {
        Value::String(text) => {
            if text == ROOM_PLACEHOLDER {
                *text = room.to_string();
            } else if text == ROOM2_PLACEHOLDER {
                *text = room2.to_string();
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| resolve_placeholders(item, room, room2)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| resolve_placeholders(item, room, room2)),
        _ => {}
    }
}

/// Remove `ignore` JSON-pointer paths (`$.a.b`) from both sides before match.
fn strip_ignored(value: &Value, ignore: &[String]) -> Value {
    let mut copy = value.clone();
    for pointer in ignore {
        let path = pointer.trim_start_matches("$").trim_start_matches('.');
        let removed = remove_at(&mut copy, path);
        if !removed && !path.is_empty() {
            // A path that is absent on this side is fine.
        }
    }
    copy
}

fn remove_at(value: &mut Value, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let (head, rest) = match path.find('.') {
        Some(index) => (&path[..index], &path[index + 1..]),
        None => (path, ""),
    };
    match value {
        Value::Object(map) => {
            if rest.is_empty() {
                map.remove(head).is_some()
            } else if let Some(child) = map.get_mut(head) {
                remove_at(child, rest)
            } else {
                false
            }
        }
        Value::Array(items) => {
            let index: Option<usize> = head.parse().ok();
            match index.and_then(|i| items.get_mut(i)) {
                Some(child) if !rest.is_empty() => remove_at(child, rest),
                // Removing array items shifts positions; unsupported.
                _ => false,
            }
        }
        _ => false,
    }
}

/// Paths of the top-level fields present in `actual` but not in `expected`.
fn extras_of(expected: &Value, actual: &Value) -> Vec<String> {
    let mut extras = Vec::new();
    if let (Some(expected_map), Some(actual_map)) = (expected.as_object(), actual.as_object()) {
        for key in actual_map.keys() {
            if !expected_map.contains_key(key) {
                extras.push(key.clone());
            }
        }
    }
    extras.sort();
    extras
}

/// Deep-compare every path of `expected` against `actual`.
fn compare(expected: &Value, actual: &Value, prefix: &str, diff: &mut Diff) {
    match (expected, actual) {
        (Value::Object(exp_map), Value::Object(act_map)) => {
            for (key, expected_value) in exp_map {
                let path = format!("{prefix}.{key}");
                match act_map.get(key) {
                    Some(actual_value) => compare(expected_value, actual_value, &path, diff),
                    None => diff.missing.push(path),
                }
            }
        }
        (Value::Array(exp_items), Value::Array(act_items)) => {
            if exp_items.len() != act_items.len() {
                diff.unequal.push(format!(
                    "{prefix} [array length {} != {}]",
                    exp_items.len(),
                    act_items.len()
                ));
                return;
            }
            for (index, (e, a)) in exp_items.iter().zip(act_items.iter()).enumerate() {
                compare(e, a, &format!("{prefix}[{index}]"), diff);
            }
        }
        (Value::Number(exp_n), Value::Number(act_n)) => {
            if exp_n.as_f64() != act_n.as_f64() {
                diff.unequal.push(format!("{prefix} ({exp_n} != {act_n})"));
            }
        }
        (exp, act) => {
            if exp != act {
                diff.unequal.push(format!("{prefix} ({exp} != {act})"));
            }
        }
    }
}

/// Subset match: expected ⊆ actual, with ignore paths stripped on both sides.
pub fn subset_match(expected: &Value, actual: &Value, ignore: &[String]) -> (bool, Diff) {
    let expected_stripped = strip_ignored(expected, ignore);
    let actual_stripped = strip_ignored(actual, ignore);
    let mut diff = Diff::default();
    compare(&expected_stripped, &actual_stripped, "$", &mut diff);
    diff.extra = extras_of(&expected_stripped, &actual_stripped);
    (diff.is_clean(), diff)
}

struct ListenerState {
    spec: ListenerSpec,
    /// Number of frames already consumed by steps.
    consumed: usize,
}

/// Frame observed at a listener, as a JSON value.
fn frame_value(record: &FrameRecord) -> Value {
    record
        .parsed
        .clone()
        .unwrap_or_else(|| Value::String(record.text.clone()))
}

/// Run one fixture against the Electron target.
pub fn run_electron(
    fixture: &mut Fixture,
    target: &mut ElectronTarget,
    recording: bool,
) -> Result<RunResult, String> {
    let start = Instant::now();
    let mut details = Vec::new();
    let room = target.room.clone();
    let room2 = format!("{room}-fx2");

    // Apply fixture settings through the real command route.
    for (key, value) in &fixture.settings {
        target.apply_setting(key, value)?;
    }

    // Connect listeners.
    let mut live: Vec<Listener> = Vec::new();
    for spec in &fixture.listeners {
        let mut resolved = serde_json::to_value(spec).map_err(|e| fail("serialize spec", e))?;
        resolve_placeholders(&mut resolved, &room, &room2);
        let spec: ListenerSpec =
            serde_json::from_value(resolved).map_err(|e| fail("restore spec", e))?;
        let listener = match Listener::connect(target.relay_port, spec) {
            Ok(listener) => listener,
            Err(e) => {
                let _ = reset(fixture, target);
                return Err(e);
            }
        };
        live.push(listener);
    }
    let mut states: Vec<ListenerState> = fixture
        .listeners
        .clone()
        .into_iter()
        .map(|spec| ListenerState { spec, consumed: 0 })
        .collect();

    let mut last_response: Option<Value> = None;
    let mut send_cursor = 0usize;
    let mut limit_cursor = 0usize;
    let mut send_log: Vec<Value> = Vec::new();
    let mut limit_log: Vec<Value> = Vec::new();
    let mut failed: Option<String> = None;

    // Own the step: record mode writes back into the fixture while it runs.
    for step_index in 0..fixture.steps.len() {
        let step = fixture.steps[step_index].clone();
        if failed.is_some() {
            break;
        }
        let outcome = (|| -> Result<(), String> {
            // Let frames settle before evaluating expectations.
            for listener in live.iter_mut() {
                listener.poll()?;
            }
            match step {
                Step::Sleep { ms } => {
                    std::thread::sleep(Duration::from_millis(ms));
                }
                Step::InjectCapture { source, payload } => {
                    let mut payload = payload.clone();
                    if let Some(source) = source {
                        payload["type"] = Value::String(source.clone());
                    }
                    let mut resolved = payload.clone();
                    resolve_placeholders(&mut resolved, &room, &room2);
                    last_response = Some(target.inject_capture(&resolved)?);
                }
                Step::Command { request } => {
                    let mut resolved = request.clone();
                    resolve_placeholders(&mut resolved, &room, &room2);
                    last_response = Some(target.command(&resolved)?);
                }
                Step::Send { listener, frame } => {
                    let mut resolved = frame.clone();
                    resolve_placeholders(&mut resolved, &room, &room2);
                    let found = live.iter_mut().find(|l| l.spec.id == *listener);
                    match found {
                        Some(l) => l.send_json(&resolved)?,
                        None => return Err(format!("unknown listener '{listener}'")),
                    }
                }
                Step::SendText { listener, text } => {
                    let resolved = text
                        .replace(ROOM_PLACEHOLDER, &room)
                        .replace(ROOM2_PLACEHOLDER, &room2);
                    let found = live.iter_mut().find(|l| l.spec.id == *listener);
                    match found {
                        Some(l) => l.send(&resolved)?,
                        None => return Err(format!("unknown listener '{listener}'")),
                    }
                }
                Step::Expect {
                    listener,
                    frame,
                    timeout_ms,
                } => {
                    // In record mode an empty frame means "record the next
                    // frame"; in run mode it is a fixture error.
                    let wildcard = frame.is_none();
                    if wildcard && !recording {
                        return Err(
                            "expect step has no frame (record mode fills it in)".to_string()
                        );
                    }
                    let mut expected = frame.clone().unwrap_or(Value::Null);
                    resolve_placeholders(&mut expected, &room, &room2);
                    let timeout = Duration::from_millis(timeout_ms.unwrap_or(fixture.timeout_ms));
                    let deadline = Instant::now() + timeout;
                    let mut best_diff: Option<(usize, Diff)> = None;
                    let state_index = states.iter().position(|s| s.spec.id == *listener);
                    let Some(index) = state_index else {
                        return Err(format!("unknown listener '{listener}'"));
                    };
                    loop {
                        let mut any_new = false;
                        for l in live.iter_mut() {
                            l.poll()?;
                        }
                        // Scan frames after the cursor for a subset match.
                        let cursor = states[index].consumed;
                        for position in cursor..live[index].frames.len() {
                            let actual = frame_value(&live[index].frames[position]);
                            let text_check = expected
                                .get("$text")
                                .and_then(Value::as_str)
                                .map(|want| want == live[index].frames[position].text);
                            let (matched, diff) = match text_check {
                                Some(matched) => (matched, Diff::default()),
                                None if wildcard => (true, Diff::default()),
                                None => subset_match(&expected, &actual, &fixture.ignore),
                            };
                            if !matched && !wildcard {
                                let score = diff.missing.len() + diff.unequal.len();
                                if best_diff
                                    .as_ref()
                                    .map(|(best, _)| score < *best)
                                    .unwrap_or(true)
                                {
                                    best_diff = Some((score, diff.clone()));
                                }
                            }
                            if matched {
                                if recording {
                                    // Recording writes the raw frame, reviewed by hand later.
                                    *step_frame_mut(fixture, step_index) = Some(actual.clone());
                                }
                                states[index].consumed = position + 1;
                                if !diff.extra.is_empty() {
                                    details
                                        .push(format!("extra fields: {}", diff.extra.join(", ")));
                                }
                                any_new = true;
                                break;
                            }
                        }
                        if any_new {
                            return Ok(());
                        }
                        if Instant::now() > deadline {
                            let seen = &live[index].frames[cursor..];
                            let samples: Vec<String> = seen
                                .iter()
                                .take(3)
                                .map(|record| record.text.clone())
                                .collect();
                            let diff_text = best_diff
                                .map(|(_, diff)| diff.describe())
                                .filter(|text| !text.is_empty())
                                .map(|text| format!(" closest diff:{text}"))
                                .unwrap_or_default();
                            return Err(format!(
                                "no frame matching the expect on '{listener}' within {timeout:?} ({} frame(s) seen: {}){diff_text}",
                                seen.len(),
                                samples.join(" | ")
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
                Step::ExpectNone { listener, wait_ms } => {
                    let index = states
                        .iter()
                        .position(|s| s.spec.id == *listener)
                        .ok_or_else(|| format!("unknown listener '{listener}'"))?;
                    let wait = Duration::from_millis(wait_ms.unwrap_or(fixture.timeout_ms));
                    let deadline = Instant::now() + wait;
                    loop {
                        for l in live.iter_mut() {
                            l.poll()?;
                        }
                        if live[index].frames.len() > states[index].consumed {
                            let frame = frame_value(&live[index].frames[states[index].consumed]);
                            return Err(format!("unexpected frame arrived: {frame}"));
                        }
                        if Instant::now() > deadline {
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
                Step::ExpectResponse { frame } => {
                    let Some(frame) = frame else {
                        if recording {
                            *response_frame_mut(fixture, step_index) = last_response.clone();
                            return Ok(());
                        }
                        return Err("expect_response has no frame".to_string());
                    };
                    let mut expected = frame.clone();
                    resolve_placeholders(&mut expected, &room, &room2);
                    let Some(response) = last_response.clone() else {
                        return Err("no command ran before expect_response".to_string());
                    };
                    let (matched, diff) = subset_match(&expected, &response, &fixture.ignore);
                    if !matched {
                        return Err(format!("response did not match:\n{}", diff.describe()));
                    }
                }
                Step::ExpectSend { frame } => {
                    send_log.extend(target.take_send_log()?);
                    let Some(frame) = frame else {
                        if recording {
                            if let Some(entry) = send_log.get(send_cursor) {
                                *send_frame_mut(fixture, step_index) =
                                    Some(entry.get("data").cloned().unwrap_or(Value::Null));
                            }
                            send_cursor += 1;
                            return Ok(());
                        }
                        return Err("expect_send has no frame".to_string());
                    };
                    let mut expected = frame.clone();
                    resolve_placeholders(&mut expected, &room, &room2);
                    while send_cursor < send_log.len() {
                        let entry = &send_log[send_cursor];
                        let data = entry.get("data").cloned().unwrap_or(Value::Null);
                        let (matched, diff) = subset_match(&expected, &data, &fixture.ignore);
                        if matched {
                            send_cursor += 1;
                            if !diff.extra.is_empty() {
                                details.push(format!(
                                    "extra fields on send: {}",
                                    diff.extra.join(", ")
                                ));
                            }
                            return Ok(());
                        }
                        send_cursor += 1;
                    }
                    return Err(format!(
                        "no send-route call matching {expected} ({} call(s) recorded)",
                        send_log.len()
                    ));
                }
                Step::Limit { text, platform } => {
                    let expression = format!(
                        "limitMessageForPlatform({}, {})",
                        serde_json::to_string(&text).map_err(|e| fail("serialize text", e))?,
                        serde_json::to_string(&platform)
                            .map_err(|e| fail("serialize platform", e))?
                    );
                    target.evaluate(&expression, Duration::from_secs(10))?;
                }
                Step::ExpectLimit {
                    platform,
                    input,
                    output,
                } => {
                    limit_log.extend(target.take_limit_log()?);
                    let mut expected = Map::new();
                    if let Some(platform) = platform {
                        expected.insert("platform".to_string(), Value::String(platform.clone()));
                    }
                    if let Some(input) = input {
                        expected.insert("input".to_string(), input.clone());
                    }
                    if let Some(output) = output {
                        expected.insert("output".to_string(), output.clone());
                    }
                    let expected = Value::Object(expected);
                    while limit_cursor < limit_log.len() {
                        let entry = limit_log[limit_cursor].clone();
                        if recording {
                            if let Step::ExpectLimit { output: slot, .. } =
                                &mut fixture.steps[step_index]
                            {
                                if slot.is_none() {
                                    *slot =
                                        Some(entry.get("output").cloned().unwrap_or(Value::Null));
                                }
                            }
                        }
                        let (matched, _) = subset_match(&expected, &entry, &fixture.ignore);
                        if matched {
                            limit_cursor += 1;
                            return Ok(());
                        }
                        limit_cursor += 1;
                    }
                    return Err(format!("no platform limit call matching {expected}"));
                }
                Step::ExpectIncreasingId { listener, count } => {
                    let index = states
                        .iter()
                        .position(|s| s.spec.id == *listener)
                        .ok_or_else(|| format!("unknown listener '{listener}'"))?;
                    let deadline = Instant::now() + Duration::from_millis(fixture.timeout_ms * 3);
                    loop {
                        for l in live.iter_mut() {
                            l.poll()?;
                        }
                        if live[index].frames.len() >= states[index].consumed + count as usize {
                            let mut last_id: Option<f64> = None;
                            for position in
                                states[index].consumed..states[index].consumed + count as usize
                            {
                                let id = frame_value(&live[index].frames[position])
                                    .get("id")
                                    .and_then(Value::as_f64);
                                let Some(id) = id else {
                                    return Err(format!(
                                        "frame at {position} carries no numeric id: {}",
                                        frame_value(&live[index].frames[position])
                                    ));
                                };
                                if let Some(last) = last_id {
                                    if id <= last {
                                        return Err(format!(
                                            "ids not increasing: {last} then {id}"
                                        ));
                                    }
                                }
                                last_id = Some(id);
                            }
                            states[index].consumed += count as usize;
                            return Ok(());
                        }
                        if Instant::now() > deadline {
                            return Err(format!(
                                "only {} frame(s) arrived, need {count} with increasing ids",
                                live[index].frames.len() - states[index].consumed
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = outcome {
            failed = Some(format!("step {step_index} failed: {error}"));
        }
    }

    let reset_result = reset(fixture, target);

    let elapsed = start.elapsed();
    match failed {
        Some(message) => {
            let mut all = vec![message];
            all.extend(details);
            if let Err(reset_error) = reset_result {
                all.push(format!("settings reset also failed: {reset_error}"));
            }
            Ok(RunResult {
                passed: false,
                details: all,
                elapsed,
            })
        }
        None => {
            if let Err(reset_error) = reset_result {
                return Ok(RunResult {
                    passed: false,
                    details: vec![format!("settings reset failed: {reset_error}")],
                    elapsed,
                });
            }
            Ok(RunResult {
                passed: true,
                details,
                elapsed,
            })
        }
    }
}

/// Restore fixture-set settings from the startup snapshot.
fn reset(fixture: &Fixture, target: &mut ElectronTarget) -> Result<(), String> {
    let keys: Vec<String> = fixture.settings.keys().cloned().collect();
    target.reset_settings(&keys)
}

/// Write mode: replace the frame of the expect step at `step_index`.
fn step_frame_mut(fixture: &mut Fixture, step_index: usize) -> &mut Option<Value> {
    match &mut fixture.steps[step_index] {
        Step::Expect { frame, .. } => frame,
        _ => unreachable!("step_frame_mut on non-expect step"),
    }
}

fn response_frame_mut(fixture: &mut Fixture, step_index: usize) -> &mut Option<Value> {
    match &mut fixture.steps[step_index] {
        Step::ExpectResponse { frame } => frame,
        _ => unreachable!("response_frame_mut on non-expect_response step"),
    }
}

fn send_frame_mut(fixture: &mut Fixture, step_index: usize) -> &mut Option<Value> {
    match &mut fixture.steps[step_index] {
        Step::ExpectSend { frame } => frame,
        _ => unreachable!("send_frame_mut on non-expect_send step"),
    }
}

/// Serialize a fixture back to disk after recording (stable field order).
pub fn write_fixture(fixture: &Fixture) -> Result<(), String> {
    let mut raw = Map::new();
    raw.insert("name".to_string(), Value::String(fixture.name.clone()));
    raw.insert(
        "covers".to_string(),
        Value::Array(
            fixture
                .covers
                .iter()
                .map(|c| Value::String(c.clone()))
                .collect(),
        ),
    );
    if !fixture.settings.is_empty() {
        raw.insert(
            "settings".to_string(),
            Value::Object(
                fixture
                    .settings
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
        );
    }
    if !fixture.listeners.is_empty() {
        let listeners: Vec<Value> = fixture
            .listeners
            .iter()
            .map(|l| {
                let mut map = Map::new();
                map.insert("id".to_string(), Value::String(l.id.clone()));
                let join = if l.by_path {
                    format!("path:{}", l.room)
                } else {
                    l.room.clone()
                };
                map.insert("join".to_string(), Value::String(join));
                if let Some(out) = l.out {
                    map.insert("out".to_string(), Value::from(out));
                }
                if let Some(inn) = l.inn {
                    map.insert("in".to_string(), Value::from(inn));
                }
                Value::Object(map)
            })
            .collect();
        raw.insert("listeners".to_string(), Value::Array(listeners));
    }
    let steps: Vec<Value> = fixture
        .steps
        .iter()
        .map(serialize_step)
        .collect::<Result<Vec<_>, String>>()?;
    raw.insert("steps".to_string(), Value::Array(steps));
    if !fixture.ignore.is_empty() {
        raw.insert(
            "ignore".to_string(),
            Value::Array(
                fixture
                    .ignore
                    .iter()
                    .map(|i| Value::String(i.clone()))
                    .collect(),
            ),
        );
    }
    raw.insert("timeout_ms".to_string(), Value::from(fixture.timeout_ms));
    let text =
        serde_json::to_string_pretty(&Value::Object(raw)).map_err(|e| fail("serialize", e))?;
    std::fs::write(&fixture.path, text + "\n").map_err(|e| fail("write", e))?;
    Ok(())
}

fn serialize_step(step: &Step) -> Result<Value, String> {
    Ok(match step {
        Step::InjectCapture { source, payload } => match source {
            Some(source) => {
                serde_json::json!({ "inject_capture": { "source": source, "payload": payload } })
            }
            None => serde_json::json!({ "inject_capture": payload }),
        },
        Step::Command { request } => serde_json::json!({ "command": request }),
        Step::Send { listener, frame } => {
            serde_json::json!({ "send": { "listener": listener, "frame": frame } })
        }
        Step::SendText { listener, text } => {
            serde_json::json!({ "send_text": { "listener": listener, "text": text } })
        }
        Step::Expect {
            listener,
            frame,
            timeout_ms,
        } => {
            let mut map = Map::new();
            map.insert("listener".to_string(), Value::String(listener.clone()));
            if let Some(frame) = frame {
                map.insert("frame".to_string(), frame.clone());
            }
            if let Some(timeout_ms) = timeout_ms {
                map.insert("timeout_ms".to_string(), Value::from(*timeout_ms));
            }
            serde_json::json!({ "expect": Value::Object(map) })
        }
        Step::ExpectNone { listener, wait_ms } => {
            let mut map = Map::new();
            map.insert("listener".to_string(), Value::String(listener.clone()));
            if let Some(wait_ms) = wait_ms {
                map.insert("wait_ms".to_string(), Value::from(*wait_ms));
            }
            serde_json::json!({ "expect_none": Value::Object(map) })
        }
        Step::ExpectResponse { frame } => {
            let mut map = Map::new();
            if let Some(frame) = frame {
                map.insert("frame".to_string(), frame.clone());
            }
            serde_json::json!({ "expect_response": Value::Object(map) })
        }
        Step::ExpectSend { frame } => {
            let mut map = Map::new();
            if let Some(frame) = frame {
                map.insert("frame".to_string(), frame.clone());
            }
            serde_json::json!({ "expect_send": Value::Object(map) })
        }
        Step::Limit { text, platform } => serde_json::json!({
            "limit": { "text": text, "platform": platform }
        }),
        Step::ExpectLimit {
            platform,
            input,
            output,
        } => {
            let mut map = Map::new();
            if let Some(platform) = platform {
                map.insert("platform".to_string(), Value::String(platform.clone()));
            }
            if let Some(input) = input {
                map.insert("input".to_string(), input.clone());
            }
            if let Some(output) = output {
                map.insert("output".to_string(), output.clone());
            }
            serde_json::json!({ "expect_limit": Value::Object(map) })
        }
        Step::ExpectIncreasingId { listener, count } => serde_json::json!({
            "expect_increasing_id": { "listener": listener, "count": count }
        }),
        Step::Sleep { ms } => serde_json::json!({ "sleep": ms }),
    })
}

/// Print one fixture result line in the standard summary format.
pub fn print_result(name: &str, result: &RunResult) {
    let took = format!(" ({:.1}s)", result.elapsed.as_secs_f64());
    if result.passed {
        let note = if result.details.is_empty() {
            took
        } else {
            format!("{} ({})", took, result.details.join("; "))
        };
        println_now(&format!("PASS {name}{note}"));
    } else {
        println_now(&format!("FAIL {name}"));
        for line in &result.details {
            println_now(line);
        }
    }
}
