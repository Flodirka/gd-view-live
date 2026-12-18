use super::*;
use crate::testkit::{StreamProbe, TestAdapter};
use crate::{
    SourceId, SourceInput, StreamEdit, StreamEditField, StreamFields, StreamSnapshot,
    StreamSubscription,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const WAIT: Duration = Duration::from_secs(3);

fn start_test(name: &str) -> (CoreHandle, Arc<TestAdapter>, StreamProbe) {
    let profile = settings::temp_profile(name);
    let settings = SettingsStore::open(&profile).unwrap();
    settings.set("streamID", json!("stream-test")).unwrap();
    let probe = StreamProbe::default();
    let adapter = Arc::new(TestAdapter::with_stream(probe.clone()));
    let handle = start_with_adapters(
        CoreConfig {
            profile: Some(profile.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile),
            test_control_port: None,
        },
        vec![adapter.clone()],
    )
    .unwrap();
    (handle, adapter, probe)
}

async fn start_source(handle: &CoreHandle, name: &str) -> SourceId {
    let mut events = handle.subscribe();
    let id = handle
        .source_start("test", SourceMode::Api, SourceInput::Username(name.into()))
        .await
        .unwrap();
    connected(&mut events, id).await;
    id
}

async fn connected(events: &mut broadcast::Receiver<CoreEvent>, id: SourceId) {
    timeout(WAIT, async {
        loop {
            if let CoreEvent::SourceState { info } = events.recv().await.unwrap() {
                if info.id == id && info.state == crate::SourceState::Connected {
                    return;
                }
            }
        }
    })
    .await
    .unwrap();
}

async fn next_snapshot(
    events: &mut StreamSubscription,
    accept: impl Fn(&StreamSnapshot) -> bool,
) -> StreamSnapshot {
    timeout(WAIT, async {
        loop {
            if let CoreEvent::StreamSnapshot { snapshot } = events.recv().await.unwrap() {
                if accept(&snapshot) {
                    return snapshot;
                }
            }
        }
    })
    .await
    .unwrap()
}

async fn socket(handle: &CoreHandle) -> Socket {
    let port = handle.relay_status().await.unwrap().port;
    timeout(
        WAIT,
        connect_async(format!("ws://127.0.0.1:{port}/join/stream-test/4/3")),
    )
    .await
    .unwrap()
    .unwrap()
    .0
}

async fn subscribe(socket: &mut Socket) {
    socket
        .send(Message::Text(r#"{"stream_subscribe":true}"#.into()))
        .await
        .unwrap();
}

async fn relay_snapshot(socket: &mut Socket) -> StreamSnapshot {
    timeout(WAIT, async {
        loop {
            let message = socket.next().await.unwrap().unwrap();
            if let Message::Text(text) = message {
                if let Ok(CoreEvent::StreamSnapshot { snapshot }) = serde_json::from_str(&text) {
                    return snapshot;
                }
            }
        }
    })
    .await
    .unwrap()
}

fn live(viewers: Option<u32>) -> StreamFields {
    StreamFields {
        live: Some(true),
        viewers,
        ..StreamFields::default()
    }
}

#[tokio::test]
async fn totals_and_relay_use_the_same_source_snapshots() {
    let (core, adapter, _) = start_test("stream-total");
    let mut events = core.subscribe_stream();
    assert_eq!(
        core.stream_snapshot().await.unwrap(),
        StreamSnapshot::default()
    );
    let first = start_source(&core, "first").await;
    let second = start_source(&core, "second").await;
    let mut relay = socket(&core).await;
    subscribe(&mut relay).await;
    let initial = relay_snapshot(&mut relay).await;
    assert_eq!(initial, core.stream_snapshot().await.unwrap());
    assert!(initial.partial);

    adapter.report_stream(first, live(Some(0))).unwrap();
    let zero = next_snapshot(&mut events, |snapshot| snapshot.revision > initial.revision).await;
    assert_eq!(zero.sources[0].fields.viewers, Some(0));
    assert!(zero.partial);
    assert_eq!(relay_snapshot(&mut relay).await, zero);

    adapter.report_stream(second, live(Some(22))).unwrap();
    let both = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 22).await;
    assert!(!both.partial);
    assert_eq!(
        [both.sources[0].source_id, both.sources[1].source_id],
        [first, second]
    );
    assert!(both
        .sources
        .iter()
        .all(|source| source.adapter_id == "test"));
    assert_eq!(relay_snapshot(&mut relay).await, both);

    adapter.report_stream(first, live(Some(3))).unwrap();
    let sum = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 25).await;
    assert_eq!(relay_snapshot(&mut relay).await, sum);
    let mut alerts = core.subscribe();
    adapter
        .report_stream(
            second,
            StreamFields {
                live: Some(false),
                viewers: Some(22),
                ..StreamFields::default()
            },
        )
        .unwrap();
    assert_eq!(
        timeout(WAIT, alerts.recv()).await.unwrap().unwrap(),
        CoreEvent::StreamOffline { source_id: second }
    );
    let offline = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 3).await;
    assert_eq!(offline.sources[1].fields.viewers, None);
    assert!(!offline.partial);
    assert_eq!(relay_snapshot(&mut relay).await, offline);

    let old = adapter.stream_sink(0);
    old.lost(CoreError::new(CoreErrorCode::ConnectionLost));
    let lost = next_snapshot(&mut events, |snapshot| {
        snapshot.viewers_total == 0 && snapshot.partial
    })
    .await;
    assert_eq!(lost.sources[0].fields.live, None);
    assert_eq!(relay_snapshot(&mut relay).await, lost);

    let mut states = core.subscribe();
    core.source_restart(first).await.unwrap();
    super::tests::wait_for_state(&mut states, first, &crate::SourceState::Connected).await;
    old.stream_state(live(Some(999)));
    adapter.report_stream(first, live(Some(4))).unwrap();
    let resumed = next_snapshot(&mut events, |snapshot| snapshot.revision > lost.revision).await;
    assert_eq!(resumed.viewers_total, 4);
    assert_eq!(relay_snapshot(&mut relay).await, resumed);

    core.source_stop(first).await.unwrap();
    let stopped = next_snapshot(&mut events, |snapshot| snapshot.sources.len() == 1).await;
    assert_eq!(stopped.viewers_total, 0);
    assert_eq!(relay_snapshot(&mut relay).await, stopped);
    relay.close(None).await.unwrap();
    let mut reconnected = socket(&core).await;
    subscribe(&mut reconnected).await;
    assert_eq!(relay_snapshot(&mut reconnected).await, stopped);

    for _ in 0..300 {
        core.emit(CoreEvent::SourcesChanged);
    }
    assert!(matches!(
        events.recv().await,
        Err(broadcast::error::RecvError::Lagged(_))
    ));
    let recovered = core.stream_snapshot().await.unwrap();
    assert_eq!(recovered, stopped);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn edits_require_declaration_and_current_adapter_authorization() {
    let (core, adapter, probe) = start_test("stream-edit");
    let mut events = core.subscribe_stream();
    let id = start_source(&core, "broadcaster").await;
    let edit = StreamEdit {
        title: Some(" Confirmed title ".into()),
        category: None,
        ..Default::default()
    };
    assert_eq!(
        core.stream_edit(id, edit.clone()).await.unwrap_err().code,
        CoreErrorCode::StreamEditRefused
    );

    probe.authorized.store(true, Ordering::Relaxed);
    adapter.report_stream(id, live(Some(7))).unwrap();
    next_snapshot(&mut events, |snapshot| {
        snapshot.sources[0].stream.edit == [StreamEditField::Title]
    })
    .await;
    assert_eq!(
        core.stream_edit(
            id,
            StreamEdit {
                category: Some("Undeclared".into()),
                ..edit.clone()
            }
        )
        .await
        .unwrap_err()
        .code,
        CoreErrorCode::StreamEditRefused
    );
    assert_eq!(
        core.stream_edit(id, edit.clone()).await.unwrap_err().code,
        CoreErrorCode::StreamEditRefused
    );
    assert_eq!(probe.writes.load(Ordering::Relaxed), 0);

    probe.allow_write.store(true, Ordering::Relaxed);
    core.stream_edit(id, edit).await.unwrap();
    let confirmed = next_snapshot(&mut events, |snapshot| {
        snapshot.sources[0].fields.title.is_some()
    })
    .await;
    assert_eq!(
        confirmed.sources[0].fields.title.as_deref(),
        Some("Confirmed title")
    );
    assert_eq!(probe.writes.load(Ordering::Relaxed), 1);
    adapter
        .stream_sink(0)
        .lost(CoreError::new(CoreErrorCode::ConnectionLost));
    next_snapshot(&mut events, |snapshot| {
        snapshot.sources[0].stream.edit.is_empty()
    })
    .await;
    let disconnected_edit = StreamEdit {
        title: Some("Disconnected".into()),
        category: None,
        ..Default::default()
    };
    assert_eq!(
        core.stream_edit(id, disconnected_edit)
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::StreamEditRefused
    );
    assert_eq!(probe.writes.load(Ordering::Relaxed), 1);
    core.source_stop(id).await.unwrap();
    assert_eq!(
        core.stream_edit(id, StreamEdit::default())
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::SourceMissing
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn refreshes_run_only_while_a_consumer_and_pollable_source_exist() {
    let (core, _, probe) = start_test("stream-poll");
    let polls = || probe.polls.load(Ordering::Relaxed);
    let _push = start_source(&core, "push").await;
    let mut events = core.subscribe_stream();
    let pause = Duration::from_millis(110);
    sleep(pause).await;
    assert_eq!(polls(), 0);
    drop(events);

    let _chat = socket(&core).await;
    let id = start_source(&core, "polling").await;
    sleep(pause).await;
    assert_eq!(polls(), 0);

    events = core.subscribe_stream();
    let active = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 7).await;
    assert_eq!(active.sources[1].source_id, id);
    let mut relay = socket(&core).await;
    subscribe(&mut relay).await;
    assert_eq!(relay_snapshot(&mut relay).await, active);
    drop(events);
    let before_relay_only = polls();
    sleep(pause).await;
    assert!(polls() > before_relay_only);

    relay.close(None).await.unwrap();
    timeout(WAIT, async {
        while *core.stream_demand.borrow() != 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    sleep(pause).await;
    let stopped = polls();
    sleep(pause).await;
    assert_eq!(polls(), stopped);
    assert_eq!(core.stream_snapshot().await.unwrap(), active);
    println!("refreshes: 0 without a pollable source, 0 with chat only, {stopped} while subscribed, 0 after disconnect; unchanged reports published once");
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn online_and_offline_report_broadcast_changes_not_reconnects() {
    let (core, adapter, _) = start_test("stream-transitions");
    let mut events = core.subscribe_stream();
    let id = start_source(&core, "transitions").await;
    let mut alerts = core.subscribe();
    let transitions = |alerts: &mut broadcast::Receiver<CoreEvent>| {
        let mut seen = Vec::new();
        while let Ok(event) = alerts.try_recv() {
            if matches!(
                event,
                CoreEvent::StreamOnline { .. } | CoreEvent::StreamOffline { .. }
            ) {
                seen.push(event);
            }
        }
        seen
    };

    adapter.report_stream(id, live(Some(5))).unwrap();
    let first = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 5).await;
    let sink = adapter.stream_sink(0);
    sink.lost(CoreError::new(CoreErrorCode::ConnectionLost));
    let lost = next_snapshot(&mut events, |snapshot| {
        snapshot.revision > first.revision && snapshot.partial
    })
    .await;
    assert_eq!(lost.sources[0].fields.live, None);
    sink.connected();
    adapter.report_stream(id, live(Some(6))).unwrap();
    next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 6).await;
    assert_eq!(
        transitions(&mut alerts),
        [CoreEvent::StreamOnline { source_id: id }]
    );

    adapter
        .report_stream(
            id,
            StreamFields {
                live: Some(false),
                ..StreamFields::default()
            },
        )
        .unwrap();
    next_snapshot(&mut events, |snapshot| {
        snapshot.sources[0].fields.live == Some(false)
    })
    .await;
    adapter.report_stream(id, live(Some(2))).unwrap();
    next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 2).await;
    assert_eq!(
        transitions(&mut alerts),
        [
            CoreEvent::StreamOffline { source_id: id },
            CoreEvent::StreamOnline { source_id: id }
        ]
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_mode_edit_for_the_same_input_keeps_the_broadcast_state() {
    let (core, adapter, _) = start_test("stream-mode-edit");
    let mut events = core.subscribe_stream();
    let input = "mode-edit";
    let id = core
        .source_add("test", SourceMode::Api, input, true, true)
        .await
        .unwrap();
    let mut alerts = core.subscribe();
    core.source_restart(id).await.unwrap();
    connected(&mut alerts, id).await;
    adapter.report_stream(id, live(Some(5))).unwrap();
    next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 5).await;

    for mode in [SourceMode::Website, SourceMode::Api] {
        let mut states = core.subscribe();
        core.source_edit(id, mode, input, true, true).await.unwrap();
        connected(&mut states, id).await;
    }
    adapter.report_stream(id, live(Some(7))).unwrap();
    next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 7).await;

    let mut online = Vec::new();
    while let Ok(event) = alerts.try_recv() {
        if matches!(event, CoreEvent::StreamOnline { .. }) {
            online.push(event);
        }
    }
    assert_eq!(online, [CoreEvent::StreamOnline { source_id: id }]);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_refresh_reports_nothing_until_a_refresh_succeeds() {
    let (core, _, probe) = start_test("stream-refresh-failure");
    let mut events = core.subscribe_stream();
    start_source(&core, "polling").await;
    let active = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 7).await;
    assert!(!active.partial);

    probe.fail_refresh.store(true, Ordering::Relaxed);
    let failed = next_snapshot(&mut events, |snapshot| snapshot.partial).await;
    assert_eq!(failed.viewers_total, 0);
    assert_eq!(failed.sources[0].fields, StreamFields::default());

    probe.fail_refresh.store(false, Ordering::Relaxed);
    let recovered = next_snapshot(&mut events, |snapshot| snapshot.viewers_total == 7).await;
    assert!(!recovered.partial);
    core.shutdown().await.unwrap();
}
