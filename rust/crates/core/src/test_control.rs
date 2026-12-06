//! Test-control WebSocket (T146 Design). Compiled only with `--features test-control`.
//!
//! Wire protocol: one JSON request per frame with `id`, `method`, `params`;
//! one JSON response with the same `id` and `result` or `error`.
//! Methods: `reset`, `inject_capture`, `command`, `state`, `send_log`. A
//! test host that links adapters adds methods of its own through
//! [`ControlExtension`].

use crate::adapter::{Adapter, SourceId, SourceInput, SourceMode};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, CoreHandle};
use crate::hub::HubHandle;
use crate::settings::SettingsStore;
pub use crate::testkit::TestAdapter;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// The answer of one extension method.
pub type ControlCall = Pin<Box<dyn Future<Output = Result<Value, CoreError>> + Send>>;

/// Methods a test host adds to the port, for example a fixture host that
/// feeds a platform stand-in. The core knows no method of it.
pub trait ControlExtension: Send + Sync {
    /// Answer one method; `None` when the extension has no such method.
    fn call(&self, method: &str, params: Value, handle: CoreHandle) -> Option<ControlCall>;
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
    hub: HubHandle,
    adapter: Arc<TestAdapter>,
    room: String,
    extension: Option<Arc<dyn ControlExtension>>,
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
        handle.emit(CoreEvent::TestControlReady { port });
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
                        extension: extension.clone(),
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
    extension: Option<Arc<dyn ControlExtension>>,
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
            ctx.adapter.clear_sends();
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
        "stream_start" => {
            let id = ctx
                .handle
                .source_start(
                    ctx.adapter.id(),
                    SourceMode::Api,
                    SourceInput::Username("stream-fixture".into()),
                )
                .await?;
            Ok(json!(id))
        }
        "stream_report" => {
            let id = fixture_source_id(params)?;
            let fields = serde_json::from_value(params["fields"].clone())
                .map_err(|_| CoreError::new(CoreErrorCode::ProtocolError))?;
            ctx.adapter.report_stream(id, fields)?;
            Ok(Value::Null)
        }
        "stream_stop" => {
            ctx.handle.source_stop(fixture_source_id(params)?).await?;
            Ok(Value::Null)
        }
        other => {
            let call = ctx
                .extension
                .as_ref()
                .and_then(|extension| extension.call(other, params.clone(), ctx.handle.clone()));
            match call {
                Some(call) => call.await,
                None => Err(CoreError::with_data(
                    CoreErrorCode::NotImplemented,
                    json!({ "method": other }),
                )),
            }
        }
    }
}

fn fixture_source_id(params: &Value) -> Result<SourceId, CoreError> {
    params["source_id"]
        .as_u64()
        .map(SourceId)
        .ok_or_else(|| CoreError::new(CoreErrorCode::ProtocolError))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{self, CoreConfig};
    use futures_util::StreamExt;
    use std::net::TcpListener;
    use std::time::Duration;
    use tokio::sync::broadcast;
    use tokio::time::timeout;
    use tokio_tungstenite::{client_async, tungstenite::Message as WsMessage};

    /// A free port for the control port. The test must know the port before
    /// the core starts, so it is probed and freed; every other server in the
    /// tests binds port 0 and keeps its port.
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
            relay_port: Some(0),
            overlay_port: Some(0),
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
            relay_port: Some(0),
            overlay_port: Some(0),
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
