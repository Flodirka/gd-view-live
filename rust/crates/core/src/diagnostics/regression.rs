use super::*;
use crate::{CoreErrorCode, SessionStatus, SourceId, SourceInfo, SourceInput};
use serde_json::{json, Value};

const SOURCE_ID: u64 = 912_345_679;

fn source_state(id: u64, mode: SourceMode, state: SourceState) -> CoreEvent {
    CoreEvent::SourceState {
        info: SourceInfo {
            id: SourceId(id),
            adapter_id: "fixture_private_adapter".into(),
            mode,
            engine: None,
            input: SourceInput::Url("https://test.invalid/fixture_private_channel".into()),
            state,
            enabled: true,
            send: true,
            can_send: true,
        },
    }
}

fn reconnecting() -> SourceState {
    SourceState::Reconnecting {
        code: CoreErrorCode::ConnectionLost,
    }
}

fn connection(name: &str, available: bool) -> CoreEvent {
    CoreEvent::SourceConnection {
        source_id: SourceId(SOURCE_ID),
        connection: name.into(),
        available,
    }
}

#[test]
fn measures_startup_and_independent_recoveries_from_first_indication() {
    let mut counts = Counts::default();
    let start = Instant::now();
    let mut observe = |ms, event| counts.core_at(event, start + Duration::from_millis(ms));
    let api = |state| source_state(SOURCE_ID, SourceMode::Api, state);

    observe(0, api(SourceState::Connecting));
    observe(37, api(SourceState::Connected));
    observe(41, connection("eventsub", true));
    observe(59, connection("eventsub", false));
    observe(65, api(reconnecting()));
    observe(78, connection("eventsub", false));
    observe(84, api(reconnecting()));
    observe(95, connection("eventsub", true));
    let row = &serde_json::to_value(&counts).unwrap()["sources"][0];
    assert_eq!(row["state"], "reconnecting");
    assert_eq!(row["recovery"]["count"], 0);
    assert_eq!(row["eventsub"]["available"], true);

    counts.core_at(
        api(SourceState::Connected),
        start + Duration::from_millis(111),
    );
    counts.core_at(
        api(SourceState::Connected),
        start + Duration::from_millis(119),
    );
    let row = &serde_json::to_value(counts).unwrap()["sources"][0];
    assert_eq!(
        row["startup"],
        json!({"count": 1, "total_ms": 37, "max_ms": 37, "last_ms": 37})
    );
    assert_eq!(row["reconnecting_events"], 2);
    assert_eq!(row["disconnects"], 1);
    assert_eq!(
        row["recovery"],
        json!({"count": 1, "total_ms": 46, "max_ms": 46, "last_ms": 46})
    );
    assert_eq!(row["eventsub"]["unavailable_events"], 1);
    assert_eq!(row["eventsub"]["recovery"]["last_ms"], 36);
}

#[test]
fn core_lag_invalidates_open_timing_while_hub_lag_preserves_known_state() {
    let mut counts = Counts::default();
    let start = Instant::now();
    let api = |state| source_state(SOURCE_ID, SourceMode::Api, state);
    counts.core_at(
        CoreEvent::SessionChanged {
            status: SessionStatus {
                state: SessionState::Running,
                ..Default::default()
            },
        },
        start,
    );
    counts.core_at(api(SourceState::Connecting), start);
    counts.core_at(api(reconnecting()), start + Duration::from_millis(5));
    counts.core_at(
        connection("eventsub", false),
        start + Duration::from_millis(7),
    );
    counts.hub_lagged(3);
    let snapshot = serde_json::to_value(&counts).unwrap();
    assert_eq!(snapshot["missed_hub_events"], 3);
    assert_eq!(snapshot["session"], "running");
    assert_eq!(snapshot["sources"][0]["state"], "reconnecting");

    counts.core_lagged(2);
    let snapshot = serde_json::to_value(&counts).unwrap();
    assert_eq!(snapshot["missed_core_events"], 2);
    assert!(snapshot["session"].is_null());
    assert!(snapshot["sources"][0]["state"].is_null());
    assert!(snapshot["sources"][0]["eventsub"]["available"].is_null());

    counts.core_at(
        api(SourceState::Connected),
        start + Duration::from_millis(20),
    );
    counts.core_at(
        connection("eventsub", true),
        start + Duration::from_millis(25),
    );
    let row = &serde_json::to_value(counts).unwrap()["sources"][0];
    assert_eq!(row["state"], "connected");
    assert_eq!(row["disconnects"], 1);
    assert_eq!(row["startup"]["count"], 0);
    assert_eq!(row["recovery"]["count"], 0);
    assert_eq!(row["eventsub"]["recovery"]["count"], 0);
}

#[tokio::test]
async fn shutdown_reports_overflow_and_counts_the_retained_events() {
    let dir = crate::temp_profile("diagnostic-overflow");
    let file = tokio::fs::File::from_std(output(&dir).unwrap());
    let (events, core) = broadcast::channel(2);
    let (messages, hub) = broadcast::channel(2);
    let (stop, done) = oneshot::channel();
    let api = |state| source_state(SOURCE_ID, SourceMode::Api, state);
    for event in [
        api(reconnecting()),
        api(SourceState::Connected),
        api(reconnecting()),
        api(SourceState::Connected),
    ] {
        events.send(event).unwrap();
    }
    for _ in 0..5 {
        messages
            .send(HubEvent::SendRefused {
                source_id: SOURCE_ID,
                code: CoreErrorCode::SourceMissing,
            })
            .unwrap();
    }
    stop.send(()).unwrap();
    record(file, core, hub, done).await.unwrap();

    let data = latest_run(&dir);
    std::fs::remove_dir_all(dir).unwrap();
    let last: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
    assert_eq!(last["version"], 2);
    assert_eq!(last["finished"], true);
    assert_eq!(last["counts"]["missed_core_events"], 2);
    assert_eq!(last["counts"]["missed_hub_events"], 3);
    let row = &last["counts"]["sources"][0];
    assert_eq!(row["reconnecting_events"], 1);
    assert_eq!(row["recovery"]["count"], 1);
    assert_eq!(row["rejected_sends"], 2);
}

#[tokio::test]
async fn delayed_consumer_keeps_sent_queued_and_published_totals_apart() {
    use crate::adapter::{Engine, SourceSink};

    const SENT: u64 = 40;
    const DELAY: Duration = Duration::from_millis(30);
    let measurements = HubMeasurements::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let sink = SourceSink::new(SourceId(SOURCE_ID), Engine::Api, 1, tx)
        .measured(Some(measurements.clone()));
    for sequence in 0..SENT {
        sink.push(json!({ "sequence": sequence }));
    }
    sink.connected();

    let row = |snapshot: HubCounts| snapshot.sources[0].1.clone();
    let queued = row(measurements.snapshot());
    assert_eq!(queued.enqueued_payloads, SENT);
    assert_eq!(queued.peak_queued_payloads, SENT);
    assert_eq!(queued.ingress_payloads, 0);

    tokio::time::sleep(DELAY).await;
    let mut published = 0;
    while let Ok(ingest) = rx.try_recv() {
        if let crate::SourceSignal::Payload(_) = ingest.signal {
            // The consumer publishes every other payload.
            let publish = published % 2 == 0;
            measurements.dequeued(SOURCE_ID, ingest.queued_at, Instant::now(), publish);
            published += 1;
        }
    }
    let done = row(measurements.snapshot());
    assert_eq!(done.enqueued_payloads, SENT);
    assert_eq!(done.ingress_payloads, SENT);
    assert_eq!(done.peak_queued_payloads, SENT);
    assert_eq!(done.unpublished_payloads, SENT / 2);
    assert_eq!(done.publish_latency_us.count, SENT / 2);
    assert_eq!(done.queue_wait_us.count, SENT);
    assert!(done.queue_wait_us.max_us >= DELAY.as_micros() as u64);
    assert_eq!(done.queue_wait_us.log2_us.iter().sum::<u64>(), SENT);
    let json = serde_json::to_value(&done).unwrap();
    assert!(json.get("queued_payloads").is_none());
}

#[test]
fn refused_send_to_an_unknown_source_takes_no_source_slot() {
    let mut counts = Counts::default();
    counts.core(source_state(
        SOURCE_ID,
        SourceMode::Api,
        SourceState::Connected,
    ));
    for source_id in [SOURCE_ID, SOURCE_ID + 1, SOURCE_ID + 2] {
        counts.hub(HubEvent::SendRefused {
            source_id,
            code: CoreErrorCode::SourceMissing,
        });
    }
    let snapshot = serde_json::to_value(&counts).unwrap();
    assert_eq!(snapshot["sources"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["sources"][0]["rejected_sends"], 1);
    assert_eq!(snapshot["unknown_source_refusals"], 2);
    assert_eq!(snapshot["source_limit_events"], 0);

    let hub = HubMeasurements::default();
    hub.refused_unknown();
    let hub = hub.snapshot();
    assert!(hub.sources.is_empty());
    assert_eq!(hub.unknown_source_refusals, 1);
}

#[test]
fn bounds_source_rows_and_keeps_source_inputs_private() {
    let mut counts = Counts::default();
    let api = |id, state| source_state(id, SourceMode::Api, state);
    for id in SOURCE_ID..SOURCE_ID + 66 {
        counts.core(api(id, SourceState::Connecting));
    }
    counts.core(api(SOURCE_ID, SourceState::Connected));
    counts.core(connection("fixture_private_connection", false));

    let data = serde_json::to_string(&counts).unwrap();
    for private in ["fixture_private_", "test.invalid", "912345679"] {
        assert!(!data.contains(private));
    }
    let snapshot: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(snapshot["source_limit_events"], 2);
    assert_eq!(snapshot["missed_core_events"], 0);
    assert_eq!(snapshot["missed_hub_events"], 0);
    let sources = snapshot["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 64);
    assert_eq!(sources[0]["number"], 1);
    assert_eq!(sources[0]["state"], "connected");
    assert_eq!(sources[63]["number"], 64);
}

#[test]
fn rotation_removes_the_oldest_run_when_slots_are_full() {
    use std::io::Write;

    let dir = crate::temp_profile("diagnostic-rotation");
    for run in 1..=MAX_RUNS + 2 {
        let mut file = output(&dir).unwrap();
        write!(file, "run {run}").unwrap();
    }
    let mut names: Vec<String> = std::fs::read_dir(dir.join("diagnostics"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    let newest = latest_run(&dir);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(names.len(), MAX_RUNS);
    assert_eq!(names[0], "run-000003.jsonl");
    assert_eq!(names[MAX_RUNS - 1], "run-000018.jsonl");
    assert_eq!(newest, format!("run {}", MAX_RUNS + 2));
}

async fn wait_for_source_state(
    events: &mut broadcast::Receiver<CoreEvent>,
    id: SourceId,
    state: SourceState,
) {
    loop {
        if let CoreEvent::SourceState { info } = events.recv().await.unwrap() {
            if info.id == id && info.state == state {
                return;
            }
        }
    }
}

#[tokio::test]
async fn two_source_capture_matches_relay_and_recorder() {
    run_two_source_capture(false, false).await;
}

#[tokio::test]
#[ignore = "runs the 600-second loopback workload"]
async fn two_source_capture_sustained() {
    run_two_source_capture(true, false).await;
}

#[tokio::test]
async fn two_source_capture_reports_injected_delivery_faults() {
    let task = tokio::spawn(run_two_source_capture(false, true));
    let error = tokio::time::timeout(Duration::from_secs(8), task)
        .await
        .expect("fixture must finish with the last frame missing")
        .expect_err("fixture must reject broken delivery");
    let panic = error.into_panic();
    let report: Value = serde_json::from_str(panic.downcast_ref::<String>().unwrap()).unwrap();
    assert_eq!(report["relay_delivery"]["lost"], 2);
    assert_eq!(report["relay_delivery"]["duplicates"], 1);
    assert_eq!(report["relay_delivery"]["reordered"], 1);
    assert_eq!(
        report["relay_delivery"]["first_mismatch"],
        json!({"expected_id": 2, "received_id": 3})
    );
    assert_eq!(report["relay_latency_us"]["count"], 14);
    assert!(report["relay_latency_us"]["p99"].is_number());
}

async fn run_two_source_capture(sustained: bool, inject_faults: bool) {
    use crate::{
        runtime::start_with_adapters, testkit::TestAdapter, CoreConfig, Engine, SettingsStore,
    };
    use futures_util::{SinkExt, StreamExt};
    use tokio::time::{sleep_until, timeout};
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    // Use the real runtime switch without changing the environment of other tests.
    let recording = enabled();
    let explicitly_disabled = std::env::var("GDV_DIAGNOSTICS").as_deref() == Ok("0");
    if !(recording || sustained && explicitly_disabled || inject_faults) {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.env("GDV_DIAGNOSTICS", "1");
        command.args(["--exact", "--nocapture"]);
        if sustained {
            command.args([
                "--ignored",
                "diagnostics::regression::two_source_capture_sustained",
            ]);
        } else {
            command.arg("diagnostics::regression::two_source_capture_matches_relay_and_recorder");
        }
        let run = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(stdout.contains("\"relay_latency_us\""), "{stdout}");
        print!("{stdout}");
        return;
    }

    const PAIR_INTERVAL: Duration = Duration::from_millis(40);
    const SUSTAINED_PAIRS: u32 = 600 * 25;
    const ROOM: &str = "diagnostics-test";
    let pairs = if sustained { SUSTAINED_PAIRS } else { 8 };
    let duration = if sustained {
        PAIR_INTERVAL * pairs
    } else {
        Duration::ZERO
    };
    let dir = crate::temp_profile("diagnostic-two-source");
    SettingsStore::open(&dir)
        .unwrap()
        .set("streamID", json!(ROOM))
        .unwrap();
    let adapter = Arc::new(TestAdapter::default());
    let core = start_with_adapters(
        CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        },
        vec![adapter.clone()],
    )
    .unwrap();

    let run = async {
        let mut events = core.subscribe();
        let first = core
            .source_add("test", SourceMode::Api, "fixture_private_first", true, true)
            .await
            .unwrap();
        core.source_restart(first).await.unwrap();
        wait_for_source_state(&mut events, first, SourceState::Connected).await;
        let second = core
            .source_start(
                "test",
                SourceMode::Api,
                SourceInput::Username("fixture_private_second".into()),
            )
            .await
            .unwrap();
        wait_for_source_state(&mut events, second, SourceState::Connected).await;
        assert_ne!(first, second);

        let port = core.relay_status().await.unwrap().port;
        let (mut relay, _) = connect_async(format!("ws://127.0.0.1:{port}/join/{ROOM}/4"))
            .await
            .unwrap();
        loop {
            if let CoreEvent::RelayStatus { status } = events.recv().await.unwrap() {
                if status.clients == 1 {
                    break;
                }
            }
        }
        drop(events);

        let begin = Instant::now();
        let sources = [first, second];
        let reconnect_at = pairs / 2 + 1;
        const REPLY: &str = "fixture_private_reply";
        let (sent, mut timestamps) = tokio::sync::mpsc::unbounded_channel();
        let inject = async {
            for sequence in 1..=pairs {
                if sustained {
                    sleep_until((begin + PAIR_INTERVAL * (sequence - 1)).into()).await;
                }
                if sequence == reconnect_at {
                    let mut events = core.subscribe();
                    adapter
                        .lose(Engine::Api, CoreErrorCode::ConnectionLost)
                        .unwrap();
                    wait_for_source_state(&mut events, second, reconnecting()).await;
                    adapter.reconnect(Engine::Api).unwrap();
                    wait_for_source_state(&mut events, second, SourceState::Connected).await;
                }
                let pair = [(sequence - 1) * 2 + 1, sequence * 2];
                let ids: &[u32] = match (inject_faults, sequence) {
                    (true, 1 | 8) => &pair[..1],
                    (true, 2) => &[3, 2, 3],
                    _ => &pair,
                };
                for &id in ids {
                    let index = (id - 1) as usize % 2;
                    let sequence = (id - 1) / 2 + 1;
                    let sent_us = begin.elapsed().as_micros();
                    adapter
                        .capture_from_start(
                            index,
                            json!({
                                "id": id,
                                "type": "test",
                                "chatname": "fixture_private_viewer",
                                "chatmessage": "fixture_private_message",
                                "sequence": sequence
                            }),
                        )
                        .unwrap_or_else(|error| panic!("adapter rejected message {id}: {error:?}"));
                    sent.send(sent_us).unwrap();
                }
            }
            if sustained {
                sleep_until((begin + duration).into()).await;
            }
            drop(sent);
        };
        let receive = async {
            let mut samples = Vec::new();
            let mut latencies = Vec::with_capacity(pairs as usize * 2);
            for sequence in 1..=pairs {
                for (index, source_id) in sources.into_iter().enumerate() {
                    let expected_id = (sequence - 1) as usize * 2 + index + 1;
                    let sent_us = timestamps.recv().await.expect("adapter capture timestamp");
                    let frame = timeout(Duration::from_secs(5), relay.next())
                        .await
                        .unwrap_or_else(|_| {
                            panic!("relay timed out waiting for message {expected_id}")
                        })
                        .unwrap_or_else(|| panic!("relay closed before message {expected_id}"))
                        .unwrap();
                    let received_us = begin.elapsed().as_micros();
                    let payload: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    assert_eq!(
                        (&payload["id"], &payload["sequence"], &payload["tid"]),
                        (&json!(expected_id), &json!(sequence), &json!(source_id.0)),
                        "first relay mismatch at message {expected_id}, pair {sequence}, source {}",
                        index + 1
                    );
                    let latency = received_us - sent_us;
                    if sustained {
                        latencies.push(latency);
                    } else {
                        samples.push(json!({
                            "source": index + 1, "sequence": sequence, "sent_us": sent_us,
                            "received_us": received_us, "relay_latency_us": latency
                        }));
                    }
                }
                if sequence == reconnect_at {
                    relay
                        .send(Message::Text(
                            json!({ "response": REPLY, "tid": second.0 })
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                }
            }
            (samples, latencies)
        };
        let (_, (samples, latencies)) = tokio::join!(inject, receive);
        let workload_elapsed = begin.elapsed();

        assert_eq!(
            adapter.take_sends().await,
            [json!({"data": {"tid": second.0, "response": REPLY, "bot": false}})],
            "relay reply must reach the recovered source exactly once"
        );

        core.source_remove(first).await.unwrap();
        core.source_stop(second).await.unwrap();
        let error = core
            .send_text(second, "fixture_private_reply", false)
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SourceMissing);

        // The relay sends the initial stream snapshot behind any queued chat frames.
        relay
            .send(Message::Text(r#"{"stream_subscribe":true}"#.into()))
            .await
            .unwrap();
        let frame = relay.next().await.unwrap().unwrap();
        let payload: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(
            payload["event"], "stream_snapshot",
            "unexpected extra frame"
        );
        core.shutdown().await.unwrap();
        (samples, latencies, workload_elapsed)
    };
    let (observations, mut latencies, workload_elapsed) =
        timeout(duration + Duration::from_secs(10), run)
            .await
            .expect("two-source capture, relay receipt and shutdown");
    let diagnostics = dir.join("diagnostics");
    let data = if recording {
        Some(latest_run(&dir))
    } else {
        assert!(
            !diagnostics.exists(),
            "disabled recorder created its output directory"
        );
        None
    };
    std::fs::remove_dir_all(dir).unwrap();
    let last = if let Some(data) = &data {
        assert!(!data.contains("fixture_private_"));
        let last: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
        assert_eq!(last["finished"], true);
        assert_eq!(last["counts"]["missed_core_events"], 0);
        assert_eq!(last["counts"]["missed_hub_events"], 0);
        let rows = last["counts"]["sources"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (index, row) in rows.iter().enumerate() {
            assert_eq!(row["number"], index + 1);
            assert_eq!(row["mode"], "api");
            assert_eq!(row["mode_attribution"], "single_observed_mode");
            assert_eq!(row["state"], "stopped");
            assert_eq!(
                row["published"],
                pairs,
                "core publish, source {}",
                index + 1
            );
            assert_eq!(
                row["hub"]["ingress_payloads"],
                pairs,
                "adapter ingress, source {}",
                index + 1
            );
            assert_eq!(
                row["hub"]["enqueued_payloads"],
                pairs,
                "adapter enqueue, source {}",
                index + 1
            );
            assert!(row["hub"]["peak_queued_payloads"].as_u64().unwrap() >= 1);
            assert_eq!(row["hub"]["publish_latency_us"]["count"], pairs);
            assert_eq!(
                row["hub"]["unpublished_payloads"],
                0,
                "hub filtering, source {}",
                index + 1
            );
            assert_eq!(
                row["hub"]["relay_enqueued"],
                pairs,
                "relay enqueue, source {}",
                index + 1
            );
        }
        assert_eq!(rows[0]["disconnects"], 0);
        assert_eq!(rows[1]["disconnects"], 1);
        assert_eq!(rows[1]["recovery"]["count"], 1);
        assert_eq!(rows[1]["rejected_sends"], 1);
        assert_eq!(rows[1]["accepted_parts"], 1);
        assert_eq!(rows[1]["hub"]["attempted_sends"], 2);
        assert_eq!(rows[1]["hub"]["completed_sends"], 1);
        assert_eq!(rows[1]["hub"]["accepted_parts"], 1);
        assert_eq!(rows[1]["hub"]["failed_sends"], 1);
        assert_eq!(rows[1]["errors_by_code"]["source_missing"], 1);
        last
    } else {
        Value::Null
    };
    for sample in observations {
        println!("{sample}");
    }
    if sustained {
        assert_eq!(latencies.len(), 30_000);
        latencies.sort_unstable();
        let percentile = |p: usize| latencies[(latencies.len() * p).div_ceil(100) - 1];
        let process_samples: Vec<_> = data
            .iter()
            .flat_map(|data| data.lines())
            .map(|line| {
                let row: Value = serde_json::from_str(line).unwrap();
                json!({
                    "elapsed_ms": row["elapsed_ms"],
                    "current_process": row["current_process"]
                })
            })
            .collect();
        if recording {
            assert!(process_samples.len() >= 40);
        }
        let revision = option_env!("GDV_BUILD_REVISION")
            .filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()));
        println!(
            "{}",
            json!({
                "build": env!("CARGO_PKG_VERSION"), "revision": revision, "machine": last["machine"],
                "diagnostics_enabled": recording,
                "elapsed_ms": workload_elapsed.as_millis(),
                "messages_per_second": latencies.len() as f64 / workload_elapsed.as_secs_f64(),
                "relay_latency_us": {
                    "count": latencies.len(), "p50": percentile(50), "p95": percentile(95), "p99": percentile(99)
                },
                "recorder_samples": process_samples.len(),
                "sources": last["counts"]["sources"].as_array().map(Vec::as_slice).unwrap_or_default()
            })
        );
        println!("{}", json!({ "process_samples": process_samples }));
    }
}
