use gdv_adapter_twitch::Twitch;
use gdv_adapter_youtube::YouTube;
use gdv_core::runtime::start_with_kit;
use gdv_core::{temp_profile, CoreConfig, CoreErrorCode, CoreHandle, Kit, SourceMode, SourceState};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn open(profile: &Path) -> CoreHandle {
    let kit = Kit::open(profile);
    start_with_kit(
        CoreConfig {
            profile: Some(profile.into()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile.into()),
            test_control_port: None,
        },
        kit.clone(),
        vec![
            Arc::new(Twitch::new(kit.clone())),
            Arc::new(YouTube::new(kit)),
        ],
    )
    .unwrap()
}

#[tokio::test]
async fn setup_catalog_on_a_clean_profile_contains_both_adapters() {
    let profile = temp_profile("setup-real-catalog");
    let handle = open(&profile);
    assert!(handle.sources().await.unwrap().is_empty());
    assert!(handle.accounts().await.unwrap().is_empty());
    let expected: Value = serde_json::from_str(include_str!(
        "../../../../contract/fixtures-core-handle/setup/catalog.json"
    ))
    .unwrap();
    assert_eq!(
        serde_json::to_value(handle.adapters_list().await.unwrap()).unwrap(),
        expected
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

#[tokio::test]
async fn setup_edits_each_flag_and_reloads_the_profile() {
    let profile = temp_profile("setup-real-flags");
    let path = profile.join("sources.json");
    std::fs::write(
        &path,
        r#"{"version":1,"sources":[{"id":7,"adapter_id":"twitch","mode":"api","input":{"username":"test_channel"}}]}"#,
    )
    .unwrap();
    let handle = open(&profile);
    let source = handle.sources().await.unwrap().remove(0);
    assert!(source.enabled && source.send);
    assert_eq!(source.state, SourceState::Stopped);
    assert!(!source.can_send);

    let mut handle = handle;
    for (enabled, send) in [(false, true), (false, false)] {
        handle
            .source_edit(source.id, SourceMode::Api, "test_channel", enabled, send)
            .await
            .unwrap();
        let stored: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored["sources"][0]["enabled"], enabled);
        assert_eq!(stored["sources"][0]["send"], send);
        handle.shutdown().await.unwrap();
        handle = open(&profile);
        let current = handle.sources().await.unwrap().remove(0);
        assert_eq!(current.id, source.id);
        assert_eq!((current.enabled, current.send), (enabled, send));
        assert_eq!(current.state, SourceState::Stopped);
        assert!(!current.can_send);
    }
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

#[tokio::test]
async fn setup_raw_add_and_edit_forward_adapter_refusals() {
    let profile = temp_profile("setup-real-input");
    let handle = open(&profile);
    assert_eq!(
        handle
            .source_add("twitch", SourceMode::Api, "not a channel", true, true)
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::InputNotAChannel
    );
    assert!(handle.sources().await.unwrap().is_empty());
    let id = handle
        .source_add("twitch", SourceMode::Api, " @TEST_CHANNEL ", false, true)
        .await
        .unwrap();
    let source = handle.sources().await.unwrap().remove(0);
    assert_eq!(source.id, id);
    assert_eq!(source.input.value(), "test_channel");
    assert!(!source.enabled && source.send && !source.can_send);
    assert_eq!(
        handle
            .source_edit(id, SourceMode::Api, "not a channel", true, false)
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::InputNotAChannel
    );
    assert_eq!(handle.sources().await.unwrap(), [source]);
    handle
        .source_edit(id, SourceMode::Api, " #OTHER_CHANNEL ", true, false)
        .await
        .unwrap();
    assert_eq!(
        handle.sources().await.unwrap()[0].input.value(),
        "other_channel"
    );
    let id = handle
        .source_add("youtube", SourceMode::Api, "", true, true)
        .await
        .unwrap();
    let youtube = handle.sources().await.unwrap().remove(1);
    assert_eq!(youtube.id, id);
    assert_eq!(youtube.input.value(), "");
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

#[tokio::test]
async fn setup_client_status_returns_only_presence_and_redirect() {
    let profile = temp_profile("setup-real-client-status");
    let handle = open(&profile);
    assert_eq!(
        serde_json::to_value(handle.signin_client_status("twitch").await.unwrap()).unwrap(),
        json!({
            "client_id_set": false,
            "client_secret_set": false,
            "redirect_address": "http://localhost:17563/auth/twitch"
        })
    );
    // Google needs a secret; a later edit without one keeps the saved secret.
    assert_eq!(
        handle
            .signin_client_set("youtube", "synthetic-client", None)
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::ClientSecretMissing
    );
    for (secret, secret_set) in [(Some("synthetic-secret"), true), (None, true)] {
        handle
            .signin_client_set("youtube", "synthetic-client", secret)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(handle.signin_client_status("youtube").await.unwrap()).unwrap(),
            json!({
                "client_id_set": true,
                "client_secret_set": secret_set,
                "redirect_address": "http://127.0.0.1:{port}/auth/google"
            })
        );
    }
    assert_eq!(
        handle
            .signin_client_status("missing")
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::AdapterMissing
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}
