//! A local obs-websocket 5 fixture. No OBS process or real broadcast.
use super::{start_with_adapters, CoreConfig};
use crate::testkit::TestAdapter;
use crate::{
    temp_profile, CoreErrorCode, CoreEvent, CoreHandle, Engine, ObsConfig, ObsState, ObsStatus,
    SessionState, SourceMode,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message};
use tokio_tungstenite::WebSocketStream;

const WAIT: Duration = Duration::from_secs(5);

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../contract/fixtures-core-handle/obs/stream.json"
    ))
    .unwrap()
}

struct Server(TcpListener);

impl Server {
    async fn local() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    fn config(&self) -> ObsConfig {
        ObsConfig {
            host: "127.0.0.1".into(),
            port: self.0.local_addr().unwrap().port(),
            auto_start: true,
            auto_stop: true,
        }
    }

    async fn identify(&self, auth: bool) -> (WebSocketStream<TcpStream>, bool) {
        timeout(WAIT, async {
            let (socket, _) = self.0.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            let data = fixture();
            let mut hello = data["hello"].clone();
            if !auth {
                hello["d"].as_object_mut().unwrap().remove("authentication");
            }
            socket.send(Message::text(hello.to_string())).await.unwrap();
            let identify = read(&mut socket).await;
            assert_eq!(identify["op"], 1);
            assert_eq!(identify["d"]["rpcVersion"], 1);
            assert_eq!(identify["d"]["eventSubscriptions"], 64);
            let accepted = if auth {
                identify["d"]["authentication"] == data["authentication"]
            } else {
                identify["d"].get("authentication").is_none()
            };
            (socket, accepted)
        })
        .await
        .expect("no OBS Identify")
    }

    async fn connect(&self, auth: bool, active: bool) -> WebSocketStream<TcpStream> {
        self.connect_with_event(auth, active, None).await
    }

    async fn connect_with_event(
        &self,
        auth: bool,
        active: bool,
        event: Option<&str>,
    ) -> WebSocketStream<TcpStream> {
        let (mut socket, accepted) = self.identify(auth).await;
        assert!(accepted);
        send(&mut socket, "identified").await;
        let request = timeout(WAIT, read(&mut socket)).await.unwrap();
        assert_eq!(request["op"], 6);
        assert_eq!(request["d"]["requestType"], "GetStreamStatus");
        if let Some(key) = event {
            send(&mut socket, key).await;
        }
        let reply = json!({"op":7,"d":{
            "requestType":"GetStreamStatus","requestId":request["d"]["requestId"],
            "requestStatus":{"result":true,"code":100},"responseData":{"outputActive":active}
        }});
        socket.send(Message::text(reply.to_string())).await.unwrap();
        socket
    }
}

async fn read(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = socket.next().await.unwrap().unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

async fn send(socket: &mut WebSocketStream<TcpStream>, key: &str) {
    socket
        .send(Message::text(fixture()[key].to_string()))
        .await
        .unwrap();
}

async fn wait_for(
    events: &mut broadcast::Receiver<CoreEvent>,
    condition: impl Fn(&ObsStatus) -> bool,
) -> ObsStatus {
    timeout(WAIT, async {
        loop {
            if let CoreEvent::ObsChanged { status } = events.recv().await.unwrap() {
                validator()
                    .validate(&json!(CoreEvent::ObsChanged {
                        status: status.clone()
                    }))
                    .unwrap();
                if condition(&status) {
                    return status;
                }
            }
        }
    })
    .await
    .expect("OBS state was not published")
}

fn core(name: &str, adapter: TestAdapter) -> (std::path::PathBuf, CoreHandle) {
    let dir = temp_profile(name);
    let handle = restart(&dir, Arc::new(adapter));
    (dir, handle)
}

fn restart(dir: &std::path::Path, adapter: Arc<TestAdapter>) -> CoreHandle {
    start_with_adapters(
        CoreConfig {
            profile: Some(dir.to_path_buf()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.to_path_buf()),
            ..CoreConfig::default()
        },
        vec![adapter],
    )
    .unwrap()
}

fn validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../../../contract/schema/core-handle.schema.json"
        ))
        .unwrap();
        jsonschema::validator_for(&schema).unwrap()
    })
}

#[test]
fn obs_contract() {
    let validator = validator();
    let data = fixture();
    for request in data["commands"].as_array().unwrap() {
        validator.validate(request).unwrap();
    }
    validator.validate(&data["off"]).unwrap();
    assert_eq!(
        json!(CoreEvent::ObsChanged {
            status: ObsStatus::default()
        }),
        data["off"]
    );
}

#[tokio::test]
async fn obs_stop_during_initial_query_stops_a_running_session() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-initial-event", TestAdapter::default());
    handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    handle.session_start().await.unwrap();
    let mut events = handle.subscribe();
    let mut config = server.config();
    config.auto_start = false;
    handle.obs_configure(Some(config), None).await.unwrap();
    let mut socket = server
        .connect_with_event(false, false, Some("stopped"))
        .await;
    wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );
    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_restores_the_vault_and_reports_a_late_failure() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-restore", TestAdapter::default());
    handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    handle
        .obs_configure(Some(server.config()), Some("fixture-password"))
        .await
        .unwrap();
    let socket = server.connect(true, false).await;
    handle.shutdown().await.unwrap();
    drop(socket);
    let adapter = Arc::new(TestAdapter::default());
    let handle = restart(&dir, adapter.clone());
    let mut events = handle.subscribe();
    let _socket = server.connect(true, true).await;
    wait_for(&mut events, |s| s.output_active).await;
    adapter
        .fail(Engine::Api, CoreErrorCode::SessionExpired)
        .unwrap();
    wait_for(&mut events, |s| {
        s.notice == Some(CoreErrorCode::AutoStartSourceFailed)
    })
    .await;
    assert_eq!(handle.session_state().await.unwrap().failures.len(), 1);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_only_connects_on_demand_and_waits_for_a_new_password_after_rejection() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-password", TestAdapter::default());
    assert_eq!(handle.obs_status().await.unwrap(), ObsStatus::default());
    let mut config = server.config();
    config.auto_start = false;
    config.auto_stop = false;
    handle.obs_configure(Some(config), None).await.unwrap();
    assert!(timeout(Duration::from_millis(100), server.0.accept())
        .await
        .is_err());
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), Some("wrong"))
        .await
        .unwrap();
    let (mut socket, accepted) = server.identify(true).await;
    assert!(!accepted);
    socket
        .close(Some(CloseFrame {
            code: 4009.into(),
            reason: "rejected".into(),
        }))
        .await
        .unwrap();
    let rejected = wait_for(&mut events, |s| {
        s.reason == Some(CoreErrorCode::ObsAuthFailed)
    })
    .await;
    assert_eq!(rejected.state, ObsState::Waiting);
    // Wait beyond the first reconnect delay before changing any settings.
    assert!(timeout(Duration::from_millis(1200), server.0.accept())
        .await
        .is_err());
    handle
        .obs_configure(Some(server.config()), None)
        .await
        .unwrap();
    assert_eq!(handle.obs_status().await.unwrap(), rejected);
    handle.shutdown().await.unwrap();
    let handle = restart(&dir, Arc::new(TestAdapter::default()));
    assert_eq!(handle.obs_status().await.unwrap(), rejected);
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), Some("fixture-password"))
        .await
        .unwrap();
    let _connected = server.connect(true, false).await;
    wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert!(!std::fs::read_to_string(dir.join("settings.json"))
        .unwrap()
        .contains("fixture-password"));
    handle.obs_configure(None, None).await.unwrap();
    assert_eq!(handle.obs_status().await.unwrap(), ObsStatus::default());
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_loopback_and_active_initial_status_report_missing_sources_until_dismissed() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-fallback", TestAdapter::default());
    handle
        .source_add("test", SourceMode::Api, "test_channel", false, true)
        .await
        .unwrap();
    let mut config = server.config();
    // IPv6 unspecified cannot reach the IPv4-only listener. No external traffic.
    config.host = "[::]".into();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(config.clone()), None)
        .await
        .unwrap();
    let mut socket = server.connect(false, true).await;
    let status = wait_for(&mut events, |s| {
        s.notice == Some(CoreErrorCode::AutoStartNoSource)
    })
    .await;
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );
    assert_eq!(status.config, Some(config));
    assert_eq!(status.connected_host.as_deref(), Some("127.0.0.1"));
    assert_eq!(status.reason, Some(CoreErrorCode::ObsLoopbackUsed));
    send(&mut socket, "stopped").await;
    let status = wait_for(&mut events, |s| !s.output_active).await;
    assert_eq!(status.notice, Some(CoreErrorCode::AutoStartNoSource));
    handle.obs_configure(None, None).await.unwrap();
    let off = handle.obs_status().await.unwrap();
    assert_eq!(off.state, ObsState::Off);
    assert_eq!(off.notice, Some(CoreErrorCode::AutoStartNoSource));
    handle.obs_dismiss_notice().await.unwrap();
    assert_eq!(handle.obs_status().await.unwrap().notice, None);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_starts_once_reconnects_without_stopping_and_stops_only_on_an_event() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-session", TestAdapter::default());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    let mut sessions = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), None)
        .await
        .unwrap();
    let mut socket = server.connect(false, false).await;
    wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    send(&mut socket, "started").await;
    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    drop(socket);
    let lost = wait_for(&mut events, |s| {
        s.reason == Some(CoreErrorCode::ObsUnreachable)
    })
    .await;
    assert_eq!(lost.state, ObsState::Waiting);
    assert!(lost.output_active);
    assert_eq!(lost.connected_host, None);
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Running
    );
    let mut socket = server
        .connect_with_event(false, false, Some("reconnecting"))
        .await;
    let armed = wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert!(!armed.output_active);
    assert_eq!(armed.reason, None);
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Running
    );
    send(&mut socket, "stopped").await;
    let starts = timeout(WAIT, async {
        let mut starts = 0;
        loop {
            if let CoreEvent::SessionChanged { status } = sessions.recv().await.unwrap() {
                if status.state == SessionState::Idle {
                    break starts;
                }
                starts += 1;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );
    assert_eq!(starts, 1);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_manual_stop_outlasts_a_reconnect_and_a_new_listener_until_a_new_stream() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-manual-stop", TestAdapter::default());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    let config = server.config();
    handle
        .obs_configure(Some(config.clone()), None)
        .await
        .unwrap();
    let socket = server.connect(false, true).await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    handle.session_stop().await.unwrap();

    drop(socket);
    wait_for(&mut events, |s| s.state == ObsState::Waiting).await;
    let socket = server.connect(false, true).await;
    let armed = wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert!(armed.output_active);
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );

    handle.obs_configure(Some(config), None).await.unwrap();
    drop(socket);
    let mut socket = server.connect(false, true).await;
    wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );

    send(&mut socket, "stopped").await;
    wait_for(&mut events, |s| !s.output_active).await;
    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_retries_startup_connection_and_starts_on_a_later_event() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-startup-retry", TestAdapter::default());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), Some("fixture-password"))
        .await
        .unwrap();
    // Reject the first connection before the OBS handshake.
    let (first, _) = timeout(WAIT, server.0.accept()).await.unwrap().unwrap();
    drop(first);
    let waiting = wait_for(&mut events, |s| {
        s.reason == Some(CoreErrorCode::ObsUnreachable)
    })
    .await;
    assert_eq!(waiting.state, ObsState::Waiting);
    assert_eq!(waiting.connected_host, None);

    let mut socket = server.connect(true, false).await;
    let armed = wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert_eq!(armed.reason, None);
    assert!(!armed.output_active);
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );

    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_reconfigure_replaces_the_listener_and_auto_stop_works_alone() {
    let first = Server::local().await;
    let second = Server::local().await;
    let (dir, handle) = core("obs-reconfigure", TestAdapter::default());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(first.config()), None)
        .await
        .unwrap();
    let mut old_socket = first.connect(false, true).await;
    wait_for(&mut events, |s| s.output_active).await;

    let mut config = second.config();
    config.auto_start = false;
    handle
        .obs_configure(Some(config.clone()), None)
        .await
        .unwrap();
    timeout(WAIT, async {
        while let Some(Ok(frame)) = old_socket.next().await {
            if matches!(frame, Message::Close(_)) || old_socket.flush().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("the replaced OBS listener kept its socket open");

    let mut socket = second.connect(false, false).await;
    wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert_eq!(handle.obs_status().await.unwrap().config, Some(config));
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);

    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    send(&mut socket, "stopped").await;
    wait_for(&mut events, |s| !s.output_active).await;
    assert_eq!(
        handle.session_state().await.unwrap().state,
        SessionState::Idle
    );
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_invalid_configuration_preserves_the_listener_and_saved_settings() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-invalid-config", TestAdapter::default());
    let config = server.config();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(config.clone()), Some("fixture-password"))
        .await
        .unwrap();
    let mut socket = server.connect(true, false).await;
    let armed = wait_for(&mut events, |s| s.state == ObsState::Armed).await;

    let mut invalid_config = config.clone();
    invalid_config.port = 0;
    let error = handle
        .obs_configure(Some(invalid_config), Some("wrong"))
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::InvalidAddress);
    assert_eq!(handle.obs_status().await.unwrap(), armed);
    send(&mut socket, "started").await;
    wait_for(&mut events, |s| s.output_active).await;
    handle.shutdown().await.unwrap();
    drop(socket);

    let handle = restart(&dir, Arc::new(TestAdapter::default()));
    let mut events = handle.subscribe();
    let _socket = server.connect(true, false).await;
    let restored = wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    assert_eq!(restored, armed);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_already_live_starts_enabled_sources_and_reports_failures() {
    let server = Server::local().await;
    let adapter = TestAdapter::default();
    adapter.refuse(Engine::Api);
    let (dir, handle) = core("obs-live", adapter);
    let source = handle
        .source_add("test", SourceMode::Website, "test_channel", true, true)
        .await
        .unwrap();
    handle
        .source_add("test", SourceMode::Api, "failed_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    let mut config = server.config();
    config.auto_stop = false;
    handle.obs_configure(Some(config), None).await.unwrap();
    let mut socket = server.connect(false, true).await;
    wait_for(&mut events, |s| {
        s.notice == Some(CoreErrorCode::AutoStartSourceFailed)
    })
    .await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    send(&mut socket, "stopped").await;
    let stopped = wait_for(&mut events, |s| !s.output_active).await;
    assert_eq!(stopped.notice, Some(CoreErrorCode::AutoStartSourceFailed));
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_reconnects_a_silent_socket_and_keeps_a_responsive_idle_socket_armed() {
    let server = Server::local().await;
    let (dir, handle) = core("obs-heartbeat", TestAdapter::default());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), None)
        .await
        .unwrap();
    // Keep TCP open without polling the socket. Tungstenite cannot reply to pings.
    let silent = server.connect(false, true).await;
    wait_for(&mut events, |s| s.output_active).await;
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    let lost = wait_for(&mut events, |s| {
        s.reason == Some(CoreErrorCode::ObsUnreachable)
    })
    .await;
    assert_eq!(lost.state, ObsState::Waiting);
    assert!(lost.output_active);
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    drop(silent);

    let mut socket = server.connect(false, true).await;
    let armed = wait_for(&mut events, |s| s.state == ObsState::Armed).await;
    // The second ping proves that the client accepted the first automatic pong.
    for _ in 0..2 {
        let frame = timeout(WAIT, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Message::Ping(_)));
        socket.flush().await.unwrap();
    }
    assert_eq!(handle.obs_status().await.unwrap(), armed);
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn obs_does_not_report_late_source_failures_after_unconfigure() {
    let server = Server::local().await;
    let dir = temp_profile("obs-unconfigure");
    let adapter = Arc::new(TestAdapter::default());
    let handle = restart(&dir, adapter.clone());
    let source = handle
        .source_add("test", SourceMode::Api, "test_channel", true, true)
        .await
        .unwrap();
    let mut events = handle.subscribe();
    handle
        .obs_configure(Some(server.config()), None)
        .await
        .unwrap();
    let _socket = server.connect(false, true).await;
    wait_for(&mut events, |s| s.output_active).await;
    handle.obs_configure(None, None).await.unwrap();
    assert_eq!(handle.session_state().await.unwrap().source_ids, [source]);
    let mut events = handle.subscribe();
    adapter
        .fail(Engine::Api, CoreErrorCode::SessionExpired)
        .unwrap();
    timeout(WAIT, async {
        loop {
            if let CoreEvent::SessionChanged { status } = events.recv().await.unwrap() {
                assert_eq!(status.failures[0].source_id, source);
                break;
            }
        }
    })
    .await
    .expect("source failure was not reported by the session");
    assert!(timeout(
        Duration::from_millis(250),
        wait_for(&mut events, |s| s.notice.is_some())
    )
    .await
    .is_err());
    assert_eq!(handle.obs_status().await.unwrap(), ObsStatus::default());
    handle.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
