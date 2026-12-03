//! Test-control WebSocket (T146 Design). Compiled only with `--features test-control`.
//!
//! Wire protocol: one JSON request per frame with `id`, `method`, `params`;
//! one JSON response with the same `id` and `result` or `error`.
//! Methods: `reset`, `inject_capture`, `command`, `state`, `send_log`.

use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, CoreHandle};
use crate::hub::HubHandle;
use crate::settings::SettingsStore;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

/// Random room for one core process. Fixtures resolve `$room` from `state`.
fn new_room() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    format!(
        "gdv-test-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

#[derive(Clone)]
pub struct TestControlHandle {
    stop: mpsc::UnboundedSender<()>,
}

impl TestControlHandle {
    pub fn stop(&self) {
        let _ = self.stop.send(());
    }
}

/// Start the test-control port. The feature is off in every release build.
pub async fn start(
    port: u16,
    handle: CoreHandle,
    settings: Arc<SettingsStore>,
    events: broadcast::Sender<CoreEvent>,
    hub: HubHandle,
) -> Result<TestControlHandle, CoreError> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(CoreError::from)?;
    let (stop, mut stop_rx) = mpsc::unbounded_channel::<()>();
    let room = new_room();
    let snapshot = Arc::new(std::sync::RwLock::new(settings.snapshot()));
    let sends: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));

    tokio::spawn(async move {
        let _ = events.send(CoreEvent::TestControlReady { port });
        loop {
            let accept = listener.accept();
            let stop = stop_rx.recv();
            tokio::select! {
                _ = stop => break,
                accepted = accept => {
                    let (socket, _peer) = match accepted {
                        Ok(pair) => pair,
                        Err(_) => break,
                    };
                    let handle = handle.clone();
                    let settings = Arc::clone(&settings);
                    let snapshot = Arc::clone(&snapshot);
                    let sends = Arc::clone(&sends);
                    let hub = hub.clone();
                    let room = room.clone();
                    tokio::spawn(async move {
                        serve(socket, handle, settings, snapshot, sends, hub, room).await;
                    });
                }
            }
        }
    });
    Ok(TestControlHandle { stop })
}

async fn serve(
    socket: TcpStream,
    handle: CoreHandle,
    settings: Arc<SettingsStore>,
    snapshot: Arc<std::sync::RwLock<Value>>,
    sends: Arc<std::sync::Mutex<Vec<Value>>>,
    hub: HubHandle,
    room: String,
) {
    let stream = match tokio_tungstenite::accept_async(socket).await {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let (mut sink, mut source) = stream.split();
    while let Some(Ok(message)) = source.next().await {
        let text = match message {
            Message::Text(text) => text.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let request: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let ctx = DispatchContext {
            handle: &handle,
            settings: &settings,
            snapshot: &snapshot,
            sends: &sends,
            hub: &hub,
            room: &room,
        };
        let response = dispatch(method, &params, &ctx).await;
        let reply = match response {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(error) => json!({
                "id": id,
                "error": { "code": error.code.as_str(), "data": error.data }
            }),
        };
        if sink
            .send(Message::Text(reply.to_string().into()))
            .await
            .is_err()
        {
            break;
        }
    }
}

struct DispatchContext<'a> {
    handle: &'a CoreHandle,
    settings: &'a SettingsStore,
    snapshot: &'a std::sync::RwLock<Value>,
    sends: &'a std::sync::Mutex<Vec<Value>>,
    hub: &'a HubHandle,
    room: &'a str,
}

async fn dispatch(
    method: &str,
    params: &Value,
    ctx: &DispatchContext<'_>,
) -> Result<Value, CoreError> {
    match method {
        "reset" => {
            let saved = match params.get("settings") {
                Some(saved) => saved.clone(),
                None => ctx.snapshot.read().expect("snapshot lock poisoned").clone(),
            };
            // The core command emits SettingsChanged for restored keys.
            ctx.handle.settings_reset(&saved).await?;
            ctx.sends.lock().expect("send log lock poisoned").clear();
            Ok(json!({ "state": true }))
        }
        "inject_capture" => {
            let payload = params.get("payload").cloned().unwrap_or(Value::Null);
            log::info!(
                "test_control method=inject_capture type={}",
                payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
            );
            ctx.hub.inject_capture(payload)?;
            Ok(json!({ "state": true }))
        }
        "command" => {
            let request = params.get("request").cloned().unwrap_or(Value::Null);
            if request.get("getSettings") == Some(&Value::Bool(true)) {
                return Ok(json!({ "state": true, "streamID": ctx.room, "socket": 1 }));
            }
            let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
            match cmd {
                "saveSetting" => {
                    let key = request
                        .get("setting")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let value = request.get("value").cloned().unwrap_or(Value::Null);
                    ctx.handle.settings_set(key, value).await?;
                    Ok(json!({ "state": true }))
                }
                "getSettings" => Ok(ctx.settings.snapshot()),
                // B3 commands (window's 6 commands)
                "fake-msg" => {
                    // Generate a fake message through the hub
                    ctx.hub.inject_capture(json!({
                        "type": "twitch",
                        "chatname": "Test viewer",
                        "chatmessage": "This is a fake message",
                        "textonly": true
                    }))?;
                    Ok(json!({ "state": true }))
                }
                "get-on-off-state" => Ok(json!({ "state": true })),
                "save-setting-flag" | "save-setting-text" => {
                    let key = request
                        .get("setting")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let value = request.get("value").cloned().unwrap_or(Value::Null);
                    ctx.handle.settings_set(key, value).await?;
                    Ok(json!({ "saved": true }))
                }
                "set-on-off-state" => Ok(json!({ "state": true })),
                "testAlert" | "test-alert" => {
                    ctx.hub.inject_capture(json!({
                        "type": "twitch",
                        "event": "new_follower",
                        "chatname": "Test viewer",
                        "chatmessage": "Test viewer followed",
                        "textonly": true
                    }))?;
                    Ok(json!({ "state": true }))
                }
                // 3 router actions
                "resetwaitlist" | "startentries" | "stopentries" => Ok(json!({ "state": true })),
                // Giveaway actions
                "startgiveaway" => Ok(
                    json!({ "state": true, "payload": { "giveaway": { "giveawayId": "test" } } }),
                ),
                "closegiveaway" => Ok(json!({ "state": true })),
                "drawgiveaway" => Ok(
                    json!({ "state": true, "payload": { "giveaway": { "winners": [{ "name": "Test" }] } } }),
                ),
                "getgiveawaystate" => Ok(json!({ "state": true, "payload": { "giveaway": null } })),
                _ => Ok(json!({ "state": false, "code": CoreErrorCode::NotImplemented.as_str() })),
            }
        }
        "state" => Ok(json!({
            "state": false,
            "room": ctx.room,
            "loadedFirst": true,
            "needs_hub": false,
        })),
        "send_log" => {
            let drained = ctx.hub.take_send_log();
            Ok(Value::Array(drained))
        }
        other => Err(CoreError::with_data(
            CoreErrorCode::NotImplemented,
            json!({ "method": other }),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{self, CoreConfig};
    use futures_util::StreamExt;
    use std::net::TcpListener;
    use std::time::Duration;
    use tokio::time::timeout;
    use tokio_tungstenite::{client_async, tungstenite::Message as WsMessage};

    fn free_port() -> u16 {
        TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    async fn control_call(port: u16, method: &str, params: Value) -> Value {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut ws, _) = client_async(format!("ws://127.0.0.1:{port}"), stream)
            .await
            .unwrap();
        let request = json!({ "id": 1, "method": method, "params": params });
        ws.send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        loop {
            if let WsMessage::Text(text) = ws.next().await.unwrap().unwrap() {
                let value: Value = serde_json::from_str(&text).unwrap();
                if let Some(error) = value.get("error") {
                    panic!("control error: {error}");
                }
                return value.get("result").cloned().unwrap_or(Value::Null);
            }
        }
    }

    async fn next_settings_changed(events: &mut broadcast::Receiver<CoreEvent>, key: &str) {
        loop {
            let event = timeout(Duration::from_secs(2), events.recv())
                .await
                .expect("SettingsChanged did not arrive")
                .unwrap();
            if let CoreEvent::SettingsChanged { key: changed } = event {
                assert_eq!(changed, key);
                return;
            }
        }
    }

    #[test]
    fn room_has_a_stable_prefix() {
        assert!(new_room().starts_with("gdv-test-"));
    }

    #[tokio::test]
    async fn save_setting_uses_core_handle_and_emits_event() {
        let dir = crate::settings::temp_profile("test-control-save");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let control_port = free_port();
        let handle = runtime::start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(free_port()),
            overlay_port: Some(free_port()),
            overlay_root: Some(dir.clone()),
            test_control_port: Some(control_port),
        })
        .unwrap();
        let mut events = handle.subscribe();

        let result = timeout(
            Duration::from_secs(3),
            control_call(
                control_port,
                "command",
                json!({ "request": {
                    "cmd": "saveSetting",
                    "type": "setting",
                    "setting": "probe",
                    "value": true
                }}),
            ),
        )
        .await
        .expect("saveSetting did not answer");
        assert_eq!(result["state"], json!(true));
        assert_eq!(handle.settings_get("probe").await.unwrap(), json!(true));
        next_settings_changed(&mut events, "probe").await;
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reset_emits_settings_changed_for_restored_keys() {
        let dir = crate::settings::temp_profile("test-control-reset");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::open(&dir).unwrap();
        store.set("probe", json!(true)).unwrap();
        drop(store);
        let control_port = free_port();
        let handle = runtime::start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(free_port()),
            overlay_port: Some(free_port()),
            overlay_root: Some(dir.clone()),
            test_control_port: Some(control_port),
        })
        .unwrap();
        let mut events = handle.subscribe();

        let saved = timeout(
            Duration::from_secs(3),
            control_call(
                control_port,
                "command",
                json!({ "request": {
                    "cmd": "saveSetting",
                    "type": "setting",
                    "setting": "probe",
                    "value": false
                }}),
            ),
        )
        .await
        .unwrap();
        assert_eq!(saved["state"], json!(true));
        next_settings_changed(&mut events, "probe").await;

        let reset = timeout(
            Duration::from_secs(3),
            control_call(control_port, "reset", json!({})),
        )
        .await
        .unwrap();
        assert_eq!(reset["state"], json!(true));
        next_settings_changed(&mut events, "probe").await;
        assert_eq!(handle.settings_get("probe").await.unwrap(), json!(true));
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
