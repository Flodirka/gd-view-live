use super::*;
use crate::{CoreErrorCode, SessionStatus, SourceId, SourceInfo, SourceInput};
use serde_json::{json, Value};

const SOURCE_ID: u64 = 912_345_679;

fn source_state(id: u64, mode: SourceMode, state: SourceState) -> CoreEvent {
    CoreEvent::SourceState {
        info: SourceInfo {
            label: "fixture_private_label".into(),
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
    assert_eq!(row["connections"][0]["available"], true);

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
    assert_eq!(row["connections"][0]["unavailable_events"], 1);
    assert_eq!(row["connections"][0]["recovery"]["last_ms"], 36);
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
    assert!(snapshot["sources"][0]["connections"][0]["available"].is_null());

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
    assert_eq!(row["connections"][0]["recovery"]["count"], 0);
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
    let hub = HubMeasurements::default();
    hub.update(SOURCE_ID + 1, |row| {
        row.observe_send_mode(SourceMode::Api);
        row.observe_send_mode(SourceMode::Website);
    });
    for source_id in [SOURCE_ID, SOURCE_ID + 1, SOURCE_ID + 2, SOURCE_ID + 3] {
        counts.hub(
            HubEvent::SendRefused {
                source_id,
                code: CoreErrorCode::SourceMissing,
            },
            &hub,
        );
    }
    let snapshot = serde_json::to_value(&counts).unwrap();
    assert_eq!(snapshot["sources"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["sources"][0]["rejected_sends"], 1);
    let first_observed_in_send = &snapshot["sources"][1];
    assert_eq!(first_observed_in_send["mode"], "api");
    assert_eq!(first_observed_in_send["mode_attribution"], "mixed");
    assert_eq!(
        first_observed_in_send["errors_by_code"]["source_missing"],
        1
    );
    assert_eq!(snapshot["unknown_source_refusals"], 2);
    assert_eq!(snapshot["source_limit_events"], 0);

    hub.refused_unknown();
    let hub = hub.snapshot();
    assert_eq!(hub.sources.len(), 1);
    assert_eq!(hub.unknown_source_refusals, 1);
}

#[test]
fn hub_samples_preserve_mixed_send_modes_without_refusal_events() {
    let hub = HubMeasurements::default();
    for mode in [SourceMode::Api, SourceMode::Website] {
        hub.update(SOURCE_ID, |row| {
            row.observe_send_mode(mode);
            row.attempted_sends += 1;
            row.failed_sends += 1;
        });
    }

    for missed in [0, 2] {
        let mut counts = Counts::default();
        counts.core(source_state(
            SOURCE_ID,
            SourceMode::Api,
            SourceState::Stopped,
        ));
        counts.hub_lagged(missed);
        assert_eq!(counts.merge_hub_sources(hub.snapshot().sources), 0);
        let report = serde_json::to_value(&counts).unwrap();
        let row = &report["sources"][0];
        assert_eq!(row["mode_attribution"], "mixed");
        assert_eq!(row["hub"]["attempted_sends"], 2);
        assert_eq!(row["hub"]["failed_sends"], 2);
        assert_eq!(row["rejected_sends"], 0);
        assert_eq!(report["missed_hub_events"], missed);
    }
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
fn numbers_auxiliary_connections_without_their_names() {
    let mut counts = Counts::default();
    for name in [
        "fixture_private_a",
        "fixture_private_b",
        "fixture_private_a",
    ] {
        counts.core(connection(name, false));
    }
    for extra in 0..MAX_CONNECTIONS {
        counts.core(connection(&format!("fixture_private_{extra}"), true));
    }
    let data = serde_json::to_string(&counts).unwrap();
    assert!(!data.contains("fixture_private_"));
    let row = &serde_json::from_str::<Value>(&data).unwrap()["sources"][0];
    let connections = row["connections"].as_array().unwrap();
    assert_eq!(connections.len(), MAX_CONNECTIONS);
    assert_eq!(connections[0]["unavailable_events"], 1);
    assert_eq!(connections[1]["unavailable_events"], 1);
    assert_eq!(connections[2]["available"], true);
    assert_eq!(row["other_connection_events"], 2);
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
    assert_clean_relay(run_two_source_capture(false, Faults::None).await);
}

#[tokio::test]
#[ignore = "runs the 600-second loopback workload"]
async fn two_source_capture_sustained() {
    assert_clean_relay(run_two_source_capture(true, Faults::None).await);
}

fn assert_clean_relay(result: Result<(), Value>) {
    if let Err(report) = result {
        println!("{report}");
        panic!("relay delivery failed");
    }
}

#[tokio::test]
async fn two_source_capture_reports_injected_delivery_faults() {
    let report = tokio::time::timeout(
        Duration::from_secs(8),
        run_two_source_capture(false, Faults::GapsAndReorder),
    )
    .await
    .expect("fixture must finish with the last frame missing")
    .expect_err("fixture must reject broken delivery");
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

#[tokio::test]
async fn two_source_capture_reports_a_trailing_duplicate() {
    let report = run_two_source_capture(false, Faults::TrailingDuplicate)
        .await
        .expect_err("fixture must reject a duplicate after all expected IDs");
    assert_eq!(report["relay_delivery"]["lost"], 0);
    assert_eq!(report["relay_delivery"]["duplicates"], 1);
    assert_eq!(report["relay_delivery"]["received"], 17);
    assert_eq!(report["relay_delivery"]["end_seen"], true);
    println!("{report}");
}

#[tokio::test]
async fn two_source_capture_waits_for_a_slow_producer() {
    assert_clean_relay(run_two_source_capture(false, Faults::DelayedArrival).await);
}

/// Relay arrivals of numbered messages: every expected id is `1..=expected`.
#[derive(Default)]
struct Delivery {
    position: u64,
    highest: u64,
    seen: std::collections::HashSet<u64>,
    duplicates: u64,
    reordered: u64,
    wrong_fields: u64,
    unexpected: u64,
    first_mismatch: Option<(u64, u64)>,
    end_seen: bool,
}

impl Delivery {
    /// Record one arrival; true when the id arrives for the first time.
    fn observe(&mut self, id: u64, fields_match: bool, expected: u64) -> bool {
        self.position += 1;
        if self.first_mismatch.is_none() && (id != self.position || !fields_match) {
            self.first_mismatch = Some((self.position, id));
        }
        self.wrong_fields += u64::from(!fields_match);
        if !(1..=expected).contains(&id) {
            self.unexpected += 1;
            return false;
        }
        if !self.seen.insert(id) {
            self.duplicates += 1;
            return false;
        }
        self.reordered += u64::from(id < self.highest);
        self.highest = self.highest.max(id);
        true
    }

    fn complete(&self, expected: u64) -> bool {
        self.seen.len() as u64 == expected
    }

    fn report(&self, expected: u64) -> Value {
        json!({
            "expected": expected,
            "received": self.position,
            "lost": expected - self.seen.len() as u64,
            "duplicates": self.duplicates,
            "reordered": self.reordered,
            "wrong_fields": self.wrong_fields,
            "unexpected": self.unexpected,
            "end_seen": self.end_seen,
            "first_mismatch": self.first_mismatch.map(|(expected_id, received_id)| {
                json!({ "expected_id": expected_id, "received_id": received_id })
            }),
        })
    }

    fn clean(&self, expected: u64) -> bool {
        self.end_seen && self.complete(expected) && self.first_mismatch.is_none()
    }
}

fn latency_summary(latencies: &mut [u128]) -> Value {
    latencies.sort_unstable();
    let percentile = |p: usize| {
        latencies
            .len()
            .checked_sub(1)
            .map(|_| latencies[(latencies.len() * p).div_ceil(100) - 1])
    };
    json!({
        "count": latencies.len(), "p50": percentile(50), "p95": percentile(95), "p99": percentile(99)
    })
}

#[test]
fn delivery_keeps_counting_after_loss_duplication_and_reordering() {
    let mut delivery = Delivery::default();
    for (id, fields_match) in [
        (1, true),
        (3, true),
        (2, true),
        (3, true),
        (5, false),
        (9, true),
    ] {
        delivery.observe(id, fields_match, 6);
    }
    assert!(!delivery.clean(6));
    assert_eq!(
        delivery.report(6),
        json!({
            "expected": 6, "received": 6, "lost": 2, "duplicates": 1, "reordered": 1,
            "wrong_fields": 1, "unexpected": 1, "end_seen": false,
            "first_mismatch": { "expected_id": 2, "received_id": 3 }
        })
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Faults {
    None,
    GapsAndReorder,
    TrailingDuplicate,
    DelayedArrival,
}

async fn run_two_source_capture(sustained: bool, faults: Faults) -> Result<(), Value> {
    use crate::{
        runtime::start_with_adapters, testkit::TestAdapter, CoreConfig, Engine, SettingsStore,
    };
    use futures_util::{SinkExt, StreamExt};
    use tokio::time::{sleep_until, timeout, timeout_at};
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    // Use the real runtime switch without changing the environment of other tests.
    let recording = enabled();
    let explicitly_disabled = std::env::var("GDV_DIAGNOSTICS").as_deref() == Ok("0");
    if !(recording || sustained && explicitly_disabled || faults != Faults::None) {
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
        return Ok(());
    }

    const PAIR_INTERVAL: Duration = Duration::from_millis(40);
    const SUSTAINED_PAIRS: u32 = 600 * 25;
    const ROOM: &str = "diagnostics-test";
    const END_MARKER: u64 = 1;
    let pairs = if sustained { SUSTAINED_PAIRS } else { 8 };
    let duration = if sustained {
        PAIR_INTERVAL * pairs
    } else {
        Duration::ZERO
    };
    let profile_tag = match faults {
        Faults::GapsAndReorder => "diagnostic-two-source-gaps",
        Faults::TrailingDuplicate => "diagnostic-two-source-duplicate",
        Faults::DelayedArrival => "diagnostic-two-source-delay",
        Faults::None if sustained => "diagnostic-two-source-sustained",
        Faults::None => "diagnostic-two-source",
    };
    let dir = crate::temp_profile(profile_tag);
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
        if !sustained {
            let error = core.send_text(first, REPLY, false).await.unwrap_err();
            assert_eq!(error.code, CoreErrorCode::SourceMissing);
        }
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
        let sent_at = Mutex::new(std::collections::HashMap::new());
        let (injected, mut injection_done) = oneshot::channel();
        let inject = async {
            if faults == Faults::DelayedArrival {
                tokio::time::sleep(Duration::from_millis(5100)).await;
            }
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
                let ids: &[u32] = match (faults, sequence) {
                    (Faults::GapsAndReorder, 1 | 8) => &pair[..1],
                    (Faults::GapsAndReorder, 2) => &[3, 2, 3],
                    (Faults::TrailingDuplicate, 8) => &[15, 16, 16],
                    _ => &pair,
                };
                for &id in ids {
                    let index = (id - 1) as usize % 2;
                    let sequence = (id - 1) / 2 + 1;
                    let sent_us = begin.elapsed().as_micros();
                    sent_at
                        .lock()
                        .unwrap()
                        .entry(u64::from(id))
                        .or_insert(sent_us);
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
                }
            }
            if sustained {
                sleep_until((begin + duration).into()).await;
            }
            // The delete traverses the same ingest and relay queues after the numbered payloads.
            adapter.delete(json!({ "id": END_MARKER })).unwrap();
            let _ = injected.send(());
        };
        let receive = async {
            let expected = u64::from(pairs) * 2;
            let reply_after = u64::from(reconnect_at) * 2;
            let mut delivery = Delivery::default();
            let mut samples = Vec::new();
            let mut latencies = Vec::with_capacity(expected as usize);
            let mut replied = false;
            let mut tail_deadline = None;
            loop {
                let result = tokio::select! {
                    biased;
                    _ = &mut injection_done, if tail_deadline.is_none() => {
                        tail_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                        continue;
                    }
                    frame = async {
                        match tail_deadline {
                            Some(deadline) => timeout_at(deadline, relay.next()).await.ok().flatten(),
                            None => relay.next().await,
                        }
                    } => frame,
                };
                let Some(frame) = result else {
                    break;
                };
                let received_us = begin.elapsed().as_micros();
                let payload: Value =
                    serde_json::from_str(frame.unwrap().to_text().unwrap()).unwrap();
                if payload["delete"]["id"] == json!(END_MARKER) {
                    delivery.end_seen = true;
                    break;
                }
                let id = payload["id"].as_u64().unwrap_or(0);
                let index = id.saturating_sub(1) as usize % 2;
                let sequence = id.saturating_sub(1) / 2 + 1;
                let fields_match = payload["sequence"] == json!(sequence)
                    && payload["tid"] == json!(sources[index].0);
                if delivery.observe(id, fields_match, expected) {
                    if let Some(sent_us) = sent_at.lock().unwrap().get(&id).copied() {
                        let latency = received_us - sent_us;
                        latencies.push(latency);
                        if !sustained {
                            samples.push(json!({
                                "source": index + 1, "sequence": sequence, "sent_us": sent_us,
                                "received_us": received_us, "relay_latency_us": latency
                            }));
                        }
                    } else {
                        delivery.unexpected += 1;
                        delivery
                            .first_mismatch
                            .get_or_insert((delivery.position, id));
                    }
                }
                if !replied && id >= reply_after {
                    replied = true;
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
            (samples, latencies, delivery)
        };
        let (_, (samples, mut latencies, delivery)) = tokio::join!(inject, receive);
        let workload_elapsed = begin.elapsed();
        let expected = u64::from(pairs) * 2;
        if !delivery.clean(expected) {
            // The final distribution survives the failure.
            core.shutdown().await.unwrap();
            return Err(json!({
                "status": "delivery_failed",
                "relay_delivery": delivery.report(expected),
                "relay_latency_us": latency_summary(&mut latencies),
            }));
        }
        let delivery = delivery.report(expected);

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

        core.shutdown().await.unwrap();
        Ok((samples, latencies, workload_elapsed, delivery))
    };
    let result = timeout(duration + Duration::from_secs(10), run)
        .await
        .expect("two-source capture, relay receipt and shutdown");
    let (observations, mut latencies, workload_elapsed, delivery) = match result {
        Ok(run) => run,
        Err(report) => {
            std::fs::remove_dir_all(&dir).unwrap();
            return Err(report);
        }
    };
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
        if !sustained {
            assert_eq!(last["counts"]["unknown_source_refusals"], 0);
            assert_eq!(rows[0]["rejected_sends"], 1);
            assert_eq!(rows[0]["errors_by_code"]["source_missing"], 1);
            assert_eq!(rows[0]["hub"]["failed_sends"], 1);
        }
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
                "relay_delivery": delivery,
                "relay_latency_us": {
                    "count": latencies.len(), "p50": percentile(50), "p95": percentile(95), "p99": percentile(99)
                },
                "recorder_samples": process_samples.len(),
                "sources": last["counts"]["sources"].as_array().map(Vec::as_slice).unwrap_or_default()
            })
        );
        println!("{}", json!({ "process_samples": process_samples }));
    }
    Ok(())
}
