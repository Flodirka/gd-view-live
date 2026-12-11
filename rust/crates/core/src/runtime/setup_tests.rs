use super::{start_with_adapters, tests::wait_for_state, CoreConfig};
use crate::testkit::TestAdapter;
use crate::{temp_profile, Capability, CoreErrorCode, CoreEvent, Engine, SourceMode, SourceState};
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
fn setup_catalog_fixture_and_client_status_match_the_schema() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../../contract/schema/core-handle.schema.json"
    ))
    .unwrap();
    let catalog: Value = serde_json::from_str(include_str!(
        "../../../../../contract/fixtures-core-handle/setup/catalog.json"
    ))
    .unwrap();
    let validator_for = |name| {
        jsonschema::validator_for(&json!({
            "$schema": schema["$schema"],
            "$defs": schema["$defs"],
            "$ref": format!("#/$defs/{name}"),
        }))
        .unwrap()
    };
    assert!(validator_for("adapters_list_result")
        .validate(&catalog)
        .is_ok());
    let status = crate::SigninClientStatus {
        client_id_set: true,
        client_secret_set: true,
        redirect_address: "http://127.0.0.1:{port}/auth/test".into(),
    };
    assert!(validator_for("signin_client_status")
        .validate(&serde_json::to_value(status).unwrap())
        .is_ok());
}

#[tokio::test]
async fn setup_can_send_follows_running_engine_send_flag_and_connection() {
    let dir = temp_profile("setup-send");
    let adapter = Arc::new(TestAdapter::with_read_only_page());
    let handle = start_with_adapters(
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
    let catalog = handle.adapters_list().await.unwrap();
    let website = &catalog[0].modes[1];
    assert_eq!(website.mode, SourceMode::Website);
    assert_eq!(website.signin_roles, [crate::adapter::AccountRole::Main]);
    assert_eq!(website.engines[0].engine, Engine::SiteProtocol);
    assert!(website.engines[0].capabilities.send.is_some());
    assert_eq!(website.engines[1].engine, Engine::Page);
    assert!(website.engines[1].capabilities.send.is_none());

    let id = handle
        .source_add("test", SourceMode::Website, "test_channel", true, true)
        .await
        .unwrap();
    assert!(!handle.sources().await.unwrap()[0].can_send);
    let mut events = handle.subscribe();
    handle.source_restart(id).await.unwrap();
    let connecting = wait_for_state(&mut events, id, &SourceState::Connecting).await;
    assert!(connecting.send);
    assert!(!connecting.can_send);
    let connected = wait_for_state(&mut events, id, &SourceState::Connected).await;
    assert!(connected.can_send);
    assert_eq!(handle.sources().await.unwrap(), [connected]);

    for send in [false, true] {
        handle
            .source_edit(id, SourceMode::Website, "test_channel", true, send)
            .await
            .unwrap();
        assert!(matches!(events.try_recv(), Ok(CoreEvent::SourcesChanged)));
        let current = &handle.sources().await.unwrap()[0];
        assert_eq!(current.state, SourceState::Connected);
        assert_eq!(current.send, send);
        assert_eq!(current.can_send, send);
    }

    let code = CoreErrorCode::ConnectionLost;
    adapter.lose(Engine::SiteProtocol, code).unwrap();
    let lost = wait_for_state(&mut events, id, &SourceState::Reconnecting { code }).await;
    assert!(!lost.can_send);
    assert_eq!(handle.sources().await.unwrap(), [lost]);
    adapter.reconnect(Engine::SiteProtocol).unwrap();
    assert!(
        wait_for_state(&mut events, id, &SourceState::Connected)
            .await
            .can_send
    );

    adapter.fail(Engine::SiteProtocol, code).unwrap();
    let switched = wait_for_state(
        &mut events,
        id,
        &SourceState::Switched {
            from: Engine::SiteProtocol,
            to: Engine::Page,
            code,
            lost: vec![
                Capability::Send,
                Capability::SendMaxLength,
                Capability::CaptureUserId,
            ],
        },
    )
    .await;
    assert!(!switched.can_send);
    let page = wait_for_state(&mut events, id, &SourceState::Connected).await;
    assert_eq!(page.engine, Some(Engine::Page));
    assert!(page.send);
    assert!(!page.can_send);
    assert_eq!(handle.sources().await.unwrap(), [page]);
    adapter.fail(Engine::Page, code).unwrap();
    let failed = wait_for_state(&mut events, id, &SourceState::Error { code }).await;
    assert!(!failed.can_send);
    assert_eq!(handle.sources().await.unwrap(), [failed]);
    handle.source_stop(id).await.unwrap();
    assert!(
        !wait_for_state(&mut events, id, &SourceState::Stopped)
            .await
            .can_send
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
