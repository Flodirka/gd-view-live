use super::*;
use gdv_core::runtime::start_with_adapters;
use gdv_core::transport::http::{request, HttpRequest};
use gdv_core::{temp_profile, CoreConfig};
use serde_json::json;

#[test]
fn widget_status_uses_the_matching_live_relay_consumer() {
    let settings = json!({
        "chat-live": {"name": "Live chat", "layout": "chat"},
        "chat-idle": {"name": "Idle chat", "layout": "chat"}
    });
    let relay = RelayStatus {
        running: true,
        host: "127.0.0.1".into(),
        port: 3003,
        clients: 2,
        widgets: vec!["chat-live".into(), "chat-unknown".into()],
    };
    let locale = Locale::new("en");
    let rows = widget_views(&settings, Some(&relay), &locale);
    assert_eq!(rows.len(), 2);
    let live = rows.iter().find(|row| row.id == "chat-live").unwrap();
    assert_eq!(live.title.as_str(), "Live chat");
    assert_eq!(live.status.as_str(), "Connected");
    assert!(live.connected);
    let idle = rows.iter().find(|row| row.id == "chat-idle").unwrap();
    assert_eq!(idle.status.as_str(), "Configured");
    assert!(!idle.connected);
    assert!(widget_views(&settings, None, &locale)
        .iter()
        .all(|row| !row.connected && row.status == "Configured"));
}

#[tokio::test]
async fn widget_url_resolves_to_the_running_overlay_and_its_settings() {
    let profile = temp_profile("app-overlay-widget-url");
    let markup = "<!doctype html><title>Overlay test fixture</title>";
    std::fs::write(profile.join("overlay.html"), markup).unwrap();
    let core = start_with_adapters(
        CoreConfig {
            profile: Some(profile.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile.clone()),
            ..CoreConfig::default()
        },
        Vec::new(),
    )
    .unwrap();
    let widget = json!({"name": "Fixture chat", "layout": "chat"});
    core.settings_set("overlay_widgets.chat-test", widget.clone())
        .await
        .unwrap();
    for rejected in ["../chat-test", "chat-missing"] {
        assert!(
            matches!(widget_url(&core, rejected).await, Err(error) if error.code == CoreErrorCode::InvalidSetting)
        );
    }
    let url = widget_url(&core, "chat-test").await.unwrap();
    let pairs: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert!(url.path().ends_with("/overlay.html"));
    assert_eq!(url.port(), Some(core.overlay_status().await.unwrap().port));
    assert_eq!(
        pairs["localserverport"],
        core.relay_status().await.unwrap().port.to_string()
    );
    let room = core.settings_get("streamID").await.unwrap();
    assert!(pairs["session"] == room.as_str().unwrap());
    assert_eq!(pairs["widget"], "chat-test");

    let response = request(HttpRequest::get(url.as_str())).await.unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, markup.as_bytes());
    let settings_url = url.join("settings/chat-test").unwrap();
    let response = request(HttpRequest::get(settings_url.as_str()))
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.json().unwrap(), widget);

    let mut editor = super::editor::Editor::open(&core, "chat-test")
        .await
        .unwrap();
    assert!(editor.set("chat", "view", json!("unknown")).is_err());
    assert!(editor.set("filters", "muted", json!("not a list")).is_err());
    assert!(editor.set("root", "size", json!(0)).is_err());
    assert!(editor.set("root", "name", json!("overwritten")).is_err());
    editor.set("chat", "view", json!("Log")).unwrap();
    editor.set("root", "size", json!(24)).unwrap();
    editor.set("filters", "hideCommands", json!(true)).unwrap();
    editor.save(&core).await.unwrap();
    let style = editor.save_style(&core, "Stream").await.unwrap();
    editor.reset();
    editor.apply_style(&style).unwrap();
    editor.set("root", "size", json!(32)).unwrap();
    editor.save(&core).await.unwrap();
    let response = request(HttpRequest::get(settings_url.as_str()))
        .await
        .unwrap();
    let saved = response.json().unwrap();
    assert_eq!(saved["name"], "Fixture chat");
    assert_eq!(saved["layout"], "chat");
    assert_eq!(saved["chat"]["view"], "Log");
    assert_eq!(saved["size"], 32);
    assert_eq!(saved["filters"]["hideCommands"], true);
    assert_eq!(style["values"]["size"], 24);
    assert!(style["values"].get("name").is_none());
    assert!(style["values"].get("filters").is_none());
    let copy = editor.duplicate(&core, "Copy").await.unwrap();
    assert_ne!(copy, editor.id());
    assert_eq!(
        super::editor::Editor::open(&core, &copy)
            .await
            .unwrap()
            .value("root", "size"),
        32
    );
    super::editor::remove(&core, &copy).await.unwrap();
    assert!(widget_url(&core, &copy).await.is_err());
    let another = editor.duplicate(&core, "Another").await.unwrap();
    assert_ne!(copy, another);
    assert!(widget_url(&core, &copy).await.is_err());
    assert_eq!(widget_url(&core, "chat-test").await.unwrap(), url);
    assert!(core
        .settings_get("gdvhidecommands")
        .await
        .unwrap()
        .is_null());

    core.shutdown().await.unwrap();
    std::fs::remove_dir_all(profile).unwrap();
}
