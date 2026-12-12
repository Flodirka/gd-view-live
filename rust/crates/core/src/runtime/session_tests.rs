use super::{start_with_adapters, tests::wait_for_state, CoreConfig};
use crate::runner::SOURCES_FILE;
use crate::testkit::TestAdapter;
use crate::{
    temp_profile, CoreErrorCode, CoreEvent, CoreHandle, Engine, SessionFailure, SessionStatus,
    SourceId, SourceInput, SourceMode, SourceState, SourceStore,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

fn start_test_core(profile: &Path, adapter: Arc<TestAdapter>) -> CoreHandle {
    start_with_adapters(
        CoreConfig {
            profile: Some(profile.to_path_buf()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile.to_path_buf()),
            test_control_port: None,
        },
        vec![adapter],
    )
    .unwrap()
}

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../contract/fixtures-core-handle/session/lifecycle.json"
    ))
    .unwrap()
}

async fn next_session(events: &mut broadcast::Receiver<CoreEvent>) -> SessionStatus {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let CoreEvent::SessionChanged { status } = events.recv().await.unwrap() {
                return status;
            }
        }
    })
    .await
    .expect("no session_changed event")
}

#[test]
fn session_fixture_matches_the_schema() {
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../contract/schema/core-handle.schema.json"
    ))
    .unwrap();
    let validate = |name, instance: &Value| {
        let schema = json!({
            "$schema": contract["$schema"],
            "$defs": contract["$defs"],
            "$ref": format!("#/$defs/{name}"),
        });
        jsonschema::validator_for(&schema)
            .unwrap()
            .validate(instance)
            .unwrap();
    };
    let data = fixture();
    for command in data["commands"].as_array().unwrap() {
        validate("command", command);
    }
    validate("error_code", &data["empty_start_error"]);
    validate("session_status", &data["idle"]);
    validate("event", &data["partial_start"]);
}

#[tokio::test]
async fn session_requires_an_enabled_saved_source_and_idle_stop_is_a_noop() {
    let dir = temp_profile("session-empty");
    let handle = start_test_core(&dir, Arc::new(TestAdapter::default()));
    assert_eq!(
        json!(handle.session_stop().await.unwrap()),
        fixture()["idle"]
    );
    handle
        .source_add("test", SourceMode::Api, "test_channel", false, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    assert_eq!(
        json!(handle.session_start().await.unwrap_err().code),
        fixture()["empty_start_error"]
    );
    assert_eq!(
        handle.session_state().await.unwrap(),
        SessionStatus::default()
    );
    assert!(!std::iter::from_fn(|| events.try_recv().ok())
        .any(|event| matches!(event, CoreEvent::SessionChanged { .. })));
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn session_starts_saved_enabled_sources_and_tracks_edits_without_restarting_twice() {
    let data = fixture();
    let dir = temp_profile("session-lifecycle");
    std::fs::write(dir.join(SOURCES_FILE), data["saved"].to_string()).unwrap();
    let adapter = Arc::new(TestAdapter::default());
    adapter.refuse(Engine::Api);
    let handle = start_test_core(&dir, adapter);
    let ready = SourceId(101);
    let failed = SourceId(102);
    let disabled = SourceId(103);
    assert_eq!(
        handle.source_state(ready).await.unwrap(),
        SourceState::Stopped
    );

    let mut session_events = handle.subscribe();
    let mut source_events = handle.subscribe();
    let started = handle.session_start().await.unwrap();
    assert_eq!(json!(started), data["partial_start"]["status"]);
    let status = next_session(&mut session_events).await;
    assert_eq!(
        json!(CoreEvent::SessionChanged { status }),
        data["partial_start"]
    );
    wait_for_state(&mut source_events, ready, &SourceState::Connected).await;
    assert_eq!(
        handle.source_state(failed).await.unwrap(),
        SourceState::Error {
            code: CoreErrorCode::ConnectFailed
        }
    );
    assert_eq!(
        handle.source_state(disabled).await.unwrap(),
        SourceState::Stopped
    );

    let mut repeated_events = handle.subscribe();
    assert_eq!(handle.session_start().await.unwrap(), started);
    assert!(
        !std::iter::from_fn(|| repeated_events.try_recv().ok()).any(|event| {
            matches!(
                event,
                CoreEvent::SessionChanged { .. } | CoreEvent::SourceState { .. }
            )
        })
    );

    handle
        .source_edit(ready, SourceMode::Website, "changed_channel", false, true)
        .await
        .unwrap();
    assert_eq!(
        handle.source_state(ready).await.unwrap(),
        SourceState::Stopped
    );
    assert!(handle.session_state().await.unwrap().source_ids.is_empty());
    handle
        .source_edit(
            disabled,
            SourceMode::Website,
            "disabled_channel",
            true,
            false,
        )
        .await
        .unwrap();
    wait_for_state(&mut source_events, disabled, &SourceState::Connected).await;

    let added = handle
        .source_add("test", SourceMode::Website, "added_channel", true, true)
        .await
        .unwrap();
    let other = handle
        .source_start(
            "test",
            SourceMode::Website,
            SourceInput::Username("unsaved_channel".into()),
        )
        .await
        .unwrap();
    wait_for_state(&mut source_events, added, &SourceState::Connected).await;
    wait_for_state(&mut source_events, other, &SourceState::Connected).await;
    assert_eq!(
        handle.session_state().await.unwrap().source_ids,
        [disabled, added]
    );
    handle.source_remove(added).await.unwrap();
    assert_eq!(handle.session_state().await.unwrap().source_ids, [disabled]);
    assert_eq!(
        handle.session_stop().await.unwrap(),
        SessionStatus::default()
    );
    assert_eq!(
        handle.session_stop().await.unwrap(),
        SessionStatus::default()
    );
    assert_eq!(
        handle.source_state(disabled).await.unwrap(),
        SourceState::Stopped
    );
    assert_eq!(
        handle.source_state(other).await.unwrap(),
        SourceState::Connected
    );
    handle.source_stop(other).await.unwrap();

    let saved = SourceStore::open(&dir);
    assert_eq!(
        saved
            .list()
            .iter()
            .map(|source| (source.id, source.enabled))
            .collect::<Vec<_>>(),
        [(ready, false), (failed, true), (disabled, true)]
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_async_source_failure_does_not_stop_the_session_or_its_other_sources() {
    let dir = temp_profile("session-async-failure");
    let adapter = Arc::new(TestAdapter::default());
    let handle = start_test_core(&dir, adapter.clone());
    let api = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let website = handle
        .source_add("test", SourceMode::Website, "test_channel", true, true)
        .await
        .unwrap();
    handle.session_start().await.unwrap();

    let mut events = handle.subscribe();
    let code = CoreErrorCode::ConnectionLost;
    adapter.fail(Engine::Api, code).unwrap();
    let failed = next_session(&mut events).await;
    assert_eq!(failed.source_ids, [website]);
    assert_eq!(
        failed.failures,
        [SessionFailure {
            source_id: api,
            code
        }]
    );
    assert_eq!(handle.session_state().await.unwrap(), failed);

    handle.source_restart(api).await.unwrap();
    let restarted = next_session(&mut events).await;
    assert_eq!(restarted.source_ids, [api, website]);
    assert!(restarted.failures.is_empty());
    handle.source_stop(api).await.unwrap();
    assert_eq!(handle.session_state().await.unwrap().source_ids, [website]);
    handle
        .source_edit(api, SourceMode::Api, "test_channel", true, false)
        .await
        .unwrap();
    assert_eq!(
        handle.session_state().await.unwrap().source_ids,
        [api, website]
    );
    handle.session_stop().await.unwrap();
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn session_stop_stops_every_running_saved_source() {
    let dir = temp_profile("session-stop-all");
    let handle = start_test_core(&dir, Arc::new(TestAdapter::default()));
    let enabled = handle
        .source_add("test", SourceMode::Website, "test_channel", true, true)
        .await
        .unwrap();
    let disabled = handle
        .source_add("test", SourceMode::Api, "test_channel", false, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle.session_start().await.unwrap();
    handle.source_restart(disabled).await.unwrap();
    let other = handle
        .source_start(
            "test",
            SourceMode::Website,
            SourceInput::Username("unsaved_channel".into()),
        )
        .await
        .unwrap();
    for id in [enabled, disabled, other] {
        if handle.source_state(id).await.unwrap() != SourceState::Connected {
            wait_for_state(&mut events, id, &SourceState::Connected).await;
        }
    }

    assert_eq!(
        handle.session_stop().await.unwrap(),
        SessionStatus::default()
    );
    for id in [enabled, disabled] {
        assert_eq!(handle.source_state(id).await.unwrap(), SourceState::Stopped);
    }
    assert_eq!(
        handle.source_state(other).await.unwrap(),
        SourceState::Connected
    );
    handle.source_stop(other).await.unwrap();
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
