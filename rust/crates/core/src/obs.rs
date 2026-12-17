//! OBS only reports output state. The hub owns the chat session.
use crate::credentials::Vault;
use crate::transport::{ws, Backoff, WsStream};
use crate::{CoreError, CoreErrorCode as Code, CoreEvent, HubHandle, SessionState};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::time::{timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::Message;

const LOCAL: &str = "127.0.0.1";
const RECORD: &str = "obs";
const IDLE_BEFORE_PING: Duration = Duration::from_millis(if cfg!(test) { 750 } else { 15_000 });
const PONG_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 750 } else { 5_000 });
const PING_PAYLOAD: &[u8] = b"gdv";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObsConfig {
    pub host: String,
    pub port: u16,
    pub auto_start: bool,
    pub auto_stop: bool,
}

impl Default for ObsConfig {
    fn default() -> Self {
        Self {
            host: LOCAL.into(),
            port: 4455,
            auto_start: false,
            auto_stop: false,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct ObsSettings {
    config: ObsConfig,
    auth_input: String,
    #[serde(default)]
    rejected: bool,
}

impl std::fmt::Debug for ObsSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObsSettings")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl ObsSettings {
    pub fn new(config: ObsConfig, auth_input: Option<&str>) -> Self {
        let auth_input = String::from(auth_input.unwrap_or_default());
        Self {
            config,
            auth_input,
            rejected: false,
        }
    }

    fn validate(&self) -> Result<(), CoreError> {
        let host = &self.config.host;
        if self.config.port == 0
            || host.contains(['/', '\\', '@', '?', '#', '%'])
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
            || url::Host::parse(host).is_err()
        {
            return Err(CoreError::new(Code::InvalidAddress));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObsState {
    #[default]
    Off,
    Waiting,
    Armed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObsStatus {
    pub config: Option<ObsConfig>,
    pub state: ObsState,
    pub reason: Option<Code>,
    pub connected_host: Option<String>,
    /// Last confirmed OBS output state. Inspect state to tell whether OBS is connected.
    pub output_active: bool,
    /// An automatic session failure, retained until dismissed.
    pub notice: Option<Code>,
}

pub(crate) enum Signal {
    Connected {
        host: String,
        active: bool,
        from_event: bool,
    },
    SessionFailure,
    Output(bool),
    Lost(Code),
}

pub(crate) struct Service {
    vault: Vault,
    pub status: ObsStatus,
    events: broadcast::Sender<CoreEvent>,
    task: Option<tokio::task::JoinHandle<()>>,
    receiver: Option<mpsc::Receiver<Signal>>,
    session_failures: Option<(watch::Sender<()>, watch::Receiver<()>)>,
}

impl Service {
    pub fn open(profile: &Path, events: broadcast::Sender<CoreEvent>) -> Self {
        let mut service = Self {
            vault: Vault::open(&profile.join("vault")),
            status: ObsStatus::default(),
            events,
            task: None,
            receiver: None,
            session_failures: None,
        };
        match service.read() {
            Ok(settings) => service.install(settings),
            Err(error) => service.publish(ObsStatus {
                state: ObsState::Waiting,
                reason: Some(error.code),
                ..ObsStatus::default()
            }),
        }
        service
    }

    fn read(&self) -> Result<Option<ObsSettings>, CoreError> {
        let Some(record) = self.vault.get(RECORD)? else {
            return Ok(None);
        };
        let settings: ObsSettings =
            serde_json::from_value(record).map_err(|_| CoreError::new(Code::CredentialIo))?;
        settings
            .validate()
            .map_err(|_| CoreError::new(Code::CredentialIo))?;
        Ok(Some(settings))
    }

    pub async fn configure(&mut self, mut settings: Option<ObsSettings>) -> Result<(), CoreError> {
        if let Some(next) = &mut settings {
            next.validate()?;
            if next.auth_input.is_empty() {
                if let Some(saved) = self.read()? {
                    next.auth_input = saved.auth_input;
                    next.rejected =
                        saved.rejected || self.status.reason == Some(Code::ObsAuthFailed);
                }
            }
            self.vault.put(RECORD, &json!(next))?;
        } else {
            self.vault.remove(RECORD)?;
        }
        self.stop_listening().await;
        self.install(settings);
        Ok(())
    }

    pub async fn stop_listening(&mut self) {
        self.receiver = None;
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    fn install(&mut self, settings: Option<ObsSettings>) {
        if !settings
            .as_ref()
            .is_some_and(|settings| settings.config.auto_start)
        {
            self.session_failures = None;
        }
        // A manual stop outlasts a new listener: with auto start kept on, only
        // a new stream start starts the session again.
        let keeps_auto_start = self
            .status
            .config
            .as_ref()
            .is_some_and(|config| config.auto_start)
            && settings
                .as_ref()
                .is_some_and(|settings| settings.config.auto_start);
        let mut status = ObsStatus {
            notice: self.status.notice,
            output_active: keeps_auto_start && self.status.output_active,
            ..ObsStatus::default()
        };
        if let Some(settings) = settings {
            status.config = Some(settings.config.clone());
            if settings.config.auto_start || settings.config.auto_stop {
                status.state = ObsState::Waiting;
                if settings.rejected {
                    status.reason = Some(Code::ObsAuthFailed);
                } else {
                    let (tx, rx) = mpsc::channel(16);
                    self.receiver = Some(rx);
                    self.task = Some(tokio::spawn(listen(settings, tx)));
                }
            }
        }
        self.publish(status);
    }

    fn publish(&mut self, status: ObsStatus) {
        if self.status == status {
            return;
        }
        log::info!(
            "obs state={:?} reason={} active={} notice={}",
            status.state,
            status.reason.map_or("-", |c| c.as_str()),
            status.output_active,
            status.notice.map_or("-", |c| c.as_str())
        );
        self.status = status.clone();
        let _ = self.events.send(CoreEvent::ObsChanged { status });
    }

    pub fn dismiss(&mut self) {
        self.publish(ObsStatus {
            notice: None,
            ..self.status.clone()
        });
    }

    pub async fn next(&mut self) -> Signal {
        loop {
            tokio::select! {
                signal = async {
                    match self.receiver.as_mut() {
                        Some(receiver) => receiver.recv().await,
                        None => std::future::pending().await,
                    }
                } => match signal {
                    Some(signal) => return signal,
                    None => self.receiver = None,
                },
                failure = async {
                    match self.session_failures.as_mut() {
                        Some((_, failures)) => failures.changed().await,
                        None => std::future::pending().await,
                    }
                } => match failure {
                    Ok(()) => return Signal::SessionFailure,
                    Err(_) => self.session_failures = None,
                },
            }
        }
    }

    async fn start_session(&mut self, hub: Option<&HubHandle>, status: &mut ObsStatus) {
        let Some(hub) = hub else {
            status.notice = Some(Code::AutoStartSourceFailed);
            return;
        };
        match hub.session_state().await {
            Ok(session) if session.state == SessionState::Running => return,
            Err(_) => {
                status.notice = Some(Code::AutoStartSourceFailed);
                return;
            }
            _ => {}
        }
        // Keep unread failures when a new OBS session starts before the notice is processed.
        let (failure_tx, _) = self
            .session_failures
            .get_or_insert_with(|| watch::channel(()));
        match hub.start_session(Some(failure_tx.clone())).await {
            Ok(session) => {
                if !session.failures.is_empty() {
                    status.notice = Some(Code::AutoStartSourceFailed);
                }
            }
            Err(error) if error.code == Code::SessionNoSource => {
                status.notice = Some(Code::AutoStartNoSource);
            }
            Err(_) => status.notice = Some(Code::AutoStartSourceFailed),
        }
    }

    fn reject_password(&self) {
        if let Err(error) = self.vault.update(RECORD, |record| {
            let mut record = record.ok_or_else(|| CoreError::new(Code::CredentialIo))?;
            record["rejected"] = Value::Bool(true);
            Ok(record)
        }) {
            log::error!("obs code={}", error.code.as_str());
        }
    }

    pub async fn update(&mut self, signal: Signal, hub: Option<&HubHandle>) {
        let mut status = self.status.clone();
        let (active, from_event) = match signal {
            Signal::SessionFailure => {
                status.notice = Some(Code::AutoStartSourceFailed);
                self.publish(status);
                return;
            }
            Signal::Lost(reason) => {
                status.state = ObsState::Waiting;
                status.connected_host = None;
                status.reason = Some(reason);
                if reason == Code::ObsAuthFailed {
                    self.reject_password();
                }
                self.publish(status);
                return;
            }
            Signal::Connected {
                host,
                active,
                from_event,
            } => {
                status.state = ObsState::Armed;
                status.reason = status
                    .config
                    .as_ref()
                    .is_some_and(|config| host != config.host)
                    .then_some(Code::ObsLoopbackUsed);
                status.connected_host = Some(host);
                (active, from_event)
            }
            Signal::Output(active) => (active, true),
        };
        // An active snapshot catches a stream already in progress. A reconnect
        // during the same stream keeps a manual stop. A stopped snapshot can
        // follow a disconnect and cannot end a session.
        if let Some(config) = &status.config {
            if active && config.auto_start && !status.output_active {
                self.start_session(hub, &mut status).await;
            } else if !active && from_event && config.auto_stop {
                if let Some(hub) = hub {
                    if hub
                        .session_state()
                        .await
                        .is_ok_and(|session| session.state == SessionState::Running)
                    {
                        let _ = hub.stop_session().await;
                    }
                }
            }
        }
        status.output_active = active;
        self.publish(status);
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn listen(settings: ObsSettings, tx: mpsc::Sender<Signal>) {
    let config = &settings.config;
    let host = &config.host;
    let loopback = match url::Host::parse(host) {
        Ok(url::Host::Domain(domain)) => domain
            .trim_end_matches('.')
            .eq_ignore_ascii_case("localhost"),
        Ok(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Ok(url::Host::Ipv6(ip)) => std::net::IpAddr::from(ip).to_canonical().is_loopback(),
        Err(_) => false,
    };
    let mut backoff = Backoff::default();
    loop {
        let mut result = connect(host, &settings).await;
        if !loopback && matches!(result, Err(Code::ObsUnreachable)) {
            result = connect(LOCAL, &settings).await;
        }
        let reason = match result {
            Err(code) => code,
            Ok((socket, connected)) => {
                if tx.send(connected).await.is_err() {
                    return;
                }
                backoff.reset();
                match read_output(socket, &tx).await {
                    Ok(()) => return,
                    Err(code) => code,
                }
            }
        };
        if tx.send(Signal::Lost(reason)).await.is_err() || reason == Code::ObsAuthFailed {
            return;
        }
        backoff.wait().await;
    }
}

async fn read_output(mut socket: WsStream, tx: &mpsc::Sender<Signal>) -> Result<(), Code> {
    let mut deadline = Instant::now() + IDLE_BEFORE_PING;
    let mut awaiting_pong = false;

    loop {
        let message = match timeout_at(deadline, receive_message(&mut socket)).await {
            Ok(result) => result?,
            Err(_) if awaiting_pong => return Err(Code::ObsUnreachable),
            Err(_) => {
                awaiting_pong = true;
                deadline = Instant::now() + PONG_TIMEOUT;
                timeout_at(deadline, socket.send(Message::Ping(PING_PAYLOAD.into())))
                    .await
                    .map_err(|_| Code::ObsUnreachable)?
                    .map_err(|_| Code::ObsUnreachable)?;
                continue;
            }
        };
        if !awaiting_pong
            || matches!(&message, Message::Pong(payload) if &payload[..] == PING_PAYLOAD)
        {
            awaiting_pong = false;
            deadline = Instant::now() + IDLE_BEFORE_PING;
        }
        if let Message::Text(text) = message {
            let frame = serde_json::from_str(&text).map_err(|_| Code::ObsUnreachable)?;
            if let Some(active) = output(&frame) {
                if tx.send(Signal::Output(active)).await.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

fn output(frame: &Value) -> Option<bool> {
    let d = &frame["d"];
    if frame["op"] != 5 || d["eventType"] != "StreamStateChanged" {
        return None;
    }
    match d["eventData"]["outputState"].as_str()? {
        "OBS_WEBSOCKET_OUTPUT_STARTED" => Some(true),
        "OBS_WEBSOCKET_OUTPUT_STOPPED" => Some(false),
        _ => None,
    }
}

async fn receive_message(socket: &mut WsStream) -> Result<Message, Code> {
    let message = socket
        .next()
        .await
        .ok_or(Code::ObsUnreachable)?
        .map_err(|_| Code::ObsUnreachable)?;
    match &message {
        Message::Close(Some(frame)) if u16::from(frame.code) == 4009 => {
            return Err(Code::ObsAuthFailed);
        }
        Message::Close(_) => return Err(Code::ObsUnreachable),
        Message::Ping(_) => socket.flush().await.map_err(|_| Code::ObsUnreachable)?,
        _ => {}
    }
    Ok(message)
}

async fn receive(socket: &mut WsStream) -> Result<Value, Code> {
    loop {
        if let Message::Text(text) = receive_message(socket).await? {
            return serde_json::from_str(&text).map_err(|_| Code::ObsUnreachable);
        }
    }
}

async fn send(socket: &mut WsStream, value: Value) -> Result<(), Code> {
    socket
        .send(Message::text(value.to_string()))
        .await
        .map_err(|_| Code::ObsUnreachable)
}

fn digest(first: &str, second: &str) -> String {
    STANDARD.encode(
        Sha256::new()
            .chain_update(first)
            .chain_update(second)
            .finalize(),
    )
}

async fn connect(host: &str, settings: &ObsSettings) -> Result<(WsStream, Signal), Code> {
    timeout(Duration::from_secs(3), async {
        let url = format!("ws://{host}:{}", settings.config.port);
        let mut socket = ws::open(&url, &[])
            .await
            .map_err(|_| Code::ObsUnreachable)?;
        let hello = receive(&mut socket).await?;
        if hello["op"] != 0 || hello["d"]["rpcVersion"].as_u64().unwrap_or(0) < 1 {
            return Err(Code::ObsUnreachable);
        }
        // Subscribe only to output events. Never control OBS outputs.
        let mut identify = json!({"rpcVersion":1,"eventSubscriptions":64});
        if let Some(auth) = hello["d"].get("authentication") {
            let salt = auth["salt"].as_str().ok_or(Code::ObsUnreachable)?;
            let challenge = auth["challenge"].as_str().ok_or(Code::ObsUnreachable)?;
            identify["authentication"] =
                Value::String(digest(&digest(&settings.auth_input, salt), challenge));
        }
        send(&mut socket, json!({"op":1,"d":identify})).await?;
        if receive(&mut socket).await?["op"] != 2 {
            return Err(Code::ObsUnreachable);
        }
        send(
            &mut socket,
            json!({"op":6,"d":{"requestType":"GetStreamStatus","requestId":"initial"}}),
        )
        .await?;
        loop {
            let frame = receive(&mut socket).await?;
            // A transition can precede the initial reply. An explicit stop
            // has different semantics from an idle snapshot on reconnect.
            if let Some(active) = output(&frame) {
                return Ok((
                    socket,
                    Signal::Connected {
                        host: host.to_string(),
                        active,
                        from_event: true,
                    },
                ));
            }
            let d = &frame["d"];
            if frame["op"] == 7
                && d["requestId"] == "initial"
                && d["requestType"] == "GetStreamStatus"
            {
                if d["requestStatus"]["result"] != true {
                    return Err(Code::ObsUnreachable);
                }
                let active = d["responseData"]["outputActive"]
                    .as_bool()
                    .ok_or(Code::ObsUnreachable)?;
                return Ok((
                    socket,
                    Signal::Connected {
                        host: host.to_string(),
                        active,
                        from_event: false,
                    },
                ));
            }
        }
    })
    .await
    .map_err(|_| Code::ObsUnreachable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn obs_retains_a_source_failure_when_the_shared_events_lag() {
        use crate::hub::{start_hub, HubConfig};
        use crate::testkit::TestAdapter;
        use crate::{Engine, Registry, SettingsStore, SourceMode, SourceStore};
        use std::sync::Arc;

        let profile = crate::temp_profile("obs-session-event-lag");
        let (events, mut public_events) = broadcast::channel(32);
        let relay = crate::relay::start(
            &crate::relay::RelayConfig {
                port: 0,
                ..Default::default()
            },
            broadcast::channel(8).0,
        )
        .await
        .unwrap();
        let adapter = Arc::new(TestAdapter::default());
        let mut registry = Registry::new();
        registry.register(adapter.clone());
        let hub = start_hub(HubConfig {
            registry: Arc::new(registry),
            settings: Arc::new(SettingsStore::open(&profile).unwrap()),
            relay: relay.clone(),
            core_events: events.clone(),
            stream_id: "test-room".into(),
            first_source_id: 1,
            sources: SourceStore::open(&profile),
            stream_demand: tokio::sync::watch::channel(0).0,
        })
        .await;
        let source = hub
            .add_source(
                "test",
                SourceMode::Api,
                "test_channel".into(),
                true,
                true,
                String::new(),
            )
            .await
            .unwrap();
        let mut service = Service::open(&profile, events.clone());
        let mut status = ObsStatus::default();
        service.start_session(Some(&hub), &mut status).await;
        assert_eq!(status.notice, None);

        let wait_for_failure = |mut receiver: broadcast::Receiver<CoreEvent>| async move {
            timeout(Duration::from_secs(2), async {
                loop {
                    if let CoreEvent::SessionChanged { status } = receiver.recv().await.unwrap() {
                        if status
                            .failures
                            .iter()
                            .any(|failure| failure.source_id == source)
                        {
                            break;
                        }
                    }
                }
            })
            .await
            .unwrap();
        };
        let auto_events = events.subscribe();
        adapter.fail(Engine::Api, Code::SessionExpired).unwrap();
        wait_for_failure(auto_events).await;
        hub.stop_session().await.unwrap();
        hub.start_session(None).await.unwrap();
        assert!(hub.session_state().await.unwrap().failures.is_empty());

        for _ in 0..32 {
            events.send(CoreEvent::Shutdown).unwrap();
        }
        assert!(matches!(
            public_events.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));

        let signal = timeout(Duration::from_secs(2), service.next())
            .await
            .unwrap();
        service.update(signal, Some(&hub)).await;
        assert_eq!(service.status.notice, Some(Code::AutoStartSourceFailed));
        service.dismiss();

        let manual_events = events.subscribe();
        adapter.fail(Engine::Api, Code::SessionExpired).unwrap();
        wait_for_failure(manual_events).await;
        assert!(service.next().now_or_never().is_none());
        assert_eq!(service.status.notice, None);
        hub.stop_session().await.unwrap();
        relay.stop();
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn inactive_obs_has_no_background_work() {
        let profile = crate::temp_profile("obs-inactive-service");
        let (events, _) = broadcast::channel(16);
        let mut service = Service::open(&profile, events);
        let assert_inactive = |service: &mut Service| {
            assert_eq!(service.status.state, ObsState::Off);
            assert!(service.task.is_none());
            assert!(service.receiver.is_none());
            assert!(service.session_failures.is_none());
            assert!(service.next().now_or_never().is_none());
        };

        assert_eq!(service.status.config, None);
        assert_inactive(&mut service);

        let config = ObsConfig::default();
        service
            .configure(Some(ObsSettings::new(config.clone(), None)))
            .now_or_never()
            .expect("inactive configuration should complete without a runtime")
            .unwrap();
        assert_eq!(service.status.config, Some(config));
        assert_inactive(&mut service);

        let _ = std::fs::remove_dir_all(profile);
    }
}
