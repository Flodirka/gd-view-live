//! Test-control WebSocket (T146 Design). Compiled only with `--features test-control`.
//!
//! Wire protocol: one JSON request per frame with `id`, `method`, `params`;
//! one JSON response with the same `id` and `result` or `error`.
//! Methods: `reset`, `inject_capture`, `command`, `state`, `send_log`.

use crate::adapter::{
    Adapter, Capabilities, InputKind, SendCapabilities, SendFlags, SigninCapabilities, Source,
    SourceHandle, SourceInput, SourceMode, SourceSink, Support,
};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, CoreHandle};
use crate::hub::HubHandle;
use crate::settings::SettingsStore;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// The adapter that fixture runs drive. It owns the payload types that
/// fixtures capture, sends in both modes and logs each send.
pub struct TestAdapter {
    types: Vec<&'static str>,
    modes: Vec<SourceMode>,
    sinks: Mutex<Vec<SourceSink>>,
    sends: Arc<Mutex<Vec<Value>>>,
}

impl Default for TestAdapter {
    fn default() -> Self {
        Self {
            types: vec!["test", "twitch", "youtube", "youtubeshorts"],
            modes: vec![SourceMode::Api, SourceMode::Website],
            sinks: Mutex::new(Vec::new()),
            sends: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl TestAdapter {
    /// Push a capture through the first source's sink, as a platform would.
    fn capture(&self, payload: Value) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .first()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.push(payload);
        Ok(())
    }

    /// Sends so far, as `{ "data": { tid, response, bot } }`. Waits briefly
    /// for a send that the hub has routed but the source has not run yet.
    async fn take_sends(&self) -> Vec<Value> {
        for _ in 0..20 {
            if !self
                .sends
                .lock()
                .expect("send log lock poisoned")
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        std::mem::take(&mut *self.sends.lock().expect("send log lock poisoned"))
    }
}

impl Adapter for TestAdapter {
    fn id(&self) -> &str {
        "test"
    }
    fn support(&self) -> Support {
        Support::Tested
    }
    fn types(&self) -> &[&str] {
        &self.types
    }
    fn input_kind(&self) -> InputKind {
        InputKind::Handle
    }
    fn parse_input(&self, value: &str) -> Result<SourceInput, CoreError> {
        Ok(SourceInput::Username(value.to_string()))
    }
    fn modes(&self) -> &[SourceMode] {
        &self.modes
    }
    fn capabilities(&self, mode: SourceMode) -> Capabilities {
        Capabilities {
            capture: Default::default(),
            send: Some(SendCapabilities {
                max_length: Some(500),
            }),
            signin: SigninCapabilities {
                website: mode == SourceMode::Website,
                api: mode == SourceMode::Api,
            },
        }
    }
    fn start(
        &self,
        mode: SourceMode,
        _input: SourceInput,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError> {
        let id = sink.source_id();
        let (send_tx, mut send_rx) =
            mpsc::unbounded_channel::<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>(
            );
        let sends = Arc::clone(&self.sends);
        tokio::spawn(async move {
            while let Some((text, flags, reply)) = send_rx.recv().await {
                sends.lock().expect("send log lock poisoned").push(json!({
                    "data": { "tid": id.0, "response": text, "bot": flags.bot }
                }));
                let _ = reply.send(Ok(()));
            }
        });
        self.sinks.lock().expect("sink lock poisoned").push(sink);
        Ok(Box::new(SourceHandle::new(
            id,
            "test".into(),
            mode,
            send_tx,
        )))
    }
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

/// Start the test-control port and the test source. The feature is off in
/// every release build.
pub async fn start(
    port: u16,
    handle: CoreHandle,
    settings: &SettingsStore,
    events: broadcast::Sender<CoreEvent>,
    hub: HubHandle,
    adapter: Arc<TestAdapter>,
    room: String,
) -> Result<TestControlHandle, CoreError> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(CoreError::from)?;
    hub.start_source(
        adapter.id(),
        SourceMode::Website,
        SourceInput::Username("test".into()),
    )
    .await?;
    let (stop, mut stop_rx) = mpsc::unbounded_channel::<()>();
    let snapshot = Arc::new(settings.snapshot());

    tokio::spawn(async move {
        let _ = events.send(CoreEvent::TestControlReady { port });
        loop {
            tokio::select! {
                _ = stop_rx.recv() => break,
                accepted = listener.accept() => {
                    let Ok((socket, _peer)) = accepted else { break };
                    let ctx = Context {
                        handle: handle.clone(),
                        snapshot: Arc::clone(&snapshot),
                        adapter: Arc::clone(&adapter),
                        room: room.clone(),
                    };
                    tokio::spawn(serve(socket, ctx));
                }
            }
        }
    });
    Ok(TestControlHandle { stop })
}

struct Context {
    handle: CoreHandle,
    snapshot: Arc<Value>,
    adapter: Arc<TestAdapter>,
    room: String,
}

async fn serve(socket: TcpStream, ctx: Context) {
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
        let reply = match dispatch(method, &params, &ctx).await {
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

async fn dispatch(method: &str, params: &Value, ctx: &Context) -> Result<Value, CoreError> {
    match method {
        "reset" => {
            let saved = params
                .get("settings")
                .cloned()
                .unwrap_or_else(|| (*ctx.snapshot).clone());
            // The core command emits SettingsChanged for restored keys.
            ctx.handle.settings_reset(&saved).await?;
            ctx.adapter
                .sends
                .lock()
                .expect("send log lock poisoned")
                .clear();
            Ok(json!({ "state": true }))
        }
        "inject_capture" => {
            ctx.adapter
                .capture(params.get("payload").cloned().unwrap_or(Value::Null))?;
            Ok(json!({ "state": true }))
        }
        // The window's request, answered by the hub as the window gets it.
        "command" => {
            let request = params.get("request").cloned().unwrap_or(Value::Null);
            Ok(ctx.handle.hub_frame(request).await?.unwrap_or(Value::Null))
        }
        "state" => Ok(json!({
            "state": true,
            "room": ctx.room,
            "loadedFirst": true,
            "needs_hub": false,
        })),
        "send_log" => Ok(Value::Array(ctx.adapter.take_sends().await)),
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
        assert_eq!(
            handle.settings_get("probe").await.unwrap(),
            json!({ "setting": true })
        );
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
