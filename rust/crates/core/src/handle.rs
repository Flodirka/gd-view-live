//! `CoreHandle`: the only API between the window, adapters and the core.
//!
//! Commands go in on an unbounded channel. Events come out on a broadcast.
//! Command results are typed; errors are returned or emitted as coded events.
//! Nothing here panics when a receiver goes away.
//!
//! [`COMMAND_CATALOG`] and [`EVENT_CATALOG`] are the complete surface: every
//! command and event a screen or an adapter uses, under stable snake-case names
//! (`docs/CONTRACT.md`, Names). A serialized event carries its name in `event`.

use crate::adapter::{
    AccountRole, SendFlags, SourceId, SourceInfo, SourceInput, SourceMode, SourceState,
};
use crate::error::{CoreError, CoreErrorCode};
use crate::hub::SendResult;
use crate::logging::LogEntry;
use crate::media::MediaAsset;
use crate::obs::{ObsConfig, ObsSettings, ObsStatus};
use crate::registry::AdapterInfo;
use crate::stream::{StreamConsumer, StreamEdit, StreamSnapshot};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Status values carry data only. They hold no interface text.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RelayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub clients: usize,
    /// Local overlay consumers in the active room. Never expose their IDs on the wire.
    #[serde(skip)]
    pub widgets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OverlayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    /// The token is held in settings. It is never placed in an event.
    pub has_token: bool,
}

/// One signed-in account, as `accounts_list` reports it. The name and id come
/// from the platform; no token and no cookie value is ever placed here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub adapter_id: String,
    pub mode: SourceMode,
    /// `main`, or another API account role the adapter declares.
    pub role: AccountRole,
    pub name: String,
    pub id: String,
}

/// Platform apps status from the vault and the adapter declaration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SigninClientStatus {
    pub client_id_set: bool,
    pub client_secret_set: bool,
    pub redirect_address: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    #[default]
    Idle,
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionFailure {
    pub source_id: SourceId,
    pub code: CoreErrorCode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionStatus {
    pub state: SessionState,
    /// Enabled saved sources with a running engine, including reconnects.
    pub source_ids: Vec<SourceId>,
    /// Enabled saved sources whose engines failed and cannot reconnect.
    pub failures: Vec<SessionFailure>,
}

/// Coded events. Payloads carry data, never sentences.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CoreEvent {
    RelayStatus {
        status: RelayStatus,
    },
    RelayError {
        code: CoreErrorCode,
        port: u16,
    },
    OverlayStatus {
        status: OverlayStatus,
    },
    OverlayError {
        code: CoreErrorCode,
        port: u16,
    },
    /// A settings value changed. The key is the changed path in dotted form,
    /// emitted at the top level of the written value: a write to
    /// `localWebSocket.port` emits `localWebSocket`.
    ///
    /// Listener rule: a listener for a key matches that key or any of its
    /// parents, so a listener for `localWebSocket.port` reacts to a
    /// `localWebSocket` event. It never matches a child of the emitted key.
    SettingsChanged {
        key: String,
    },
    /// A saved loopback port takes effect on the next launch.
    ServiceRestartRequired {
        key: String,
        port: u16,
    },
    ObsChanged {
        status: ObsStatus,
    },
    SessionChanged {
        status: SessionStatus,
    },
    /// One source changed state: started, connected, switched engine or
    /// stopped with a code.
    SourceState {
        info: SourceInfo,
    },
    /// An auxiliary connection changed availability. Chat state is separate.
    SourceConnection {
        source_id: SourceId,
        connection: String,
        available: bool,
    },
    /// The set of running sources changed. A screen reloads `source_list`.
    SourcesChanged,
    StreamSnapshot {
        snapshot: StreamSnapshot,
    },
    StreamOnline {
        source_id: SourceId,
    },
    StreamOffline {
        source_id: SourceId,
    },
    /// The hub published a message on the dock channel (out 4). The payload
    /// is the dock payload; `source_id` is `None` for a message the hub made
    /// itself (host or bot echo).
    Message {
        source_id: Option<u64>,
        payload: Value,
    },
    /// A sign-in ended, or a mode and account role of an adapter signed
    /// out. `signed_in` tells whether a credential is stored now; `code`
    /// tells how a sign-in ended when it did not end with the full access:
    /// a failure code, or `signin_partial`. A sign-out has no code.
    SigninChanged {
        adapter_id: String,
        mode: SourceMode,
        role: AccountRole,
        signed_in: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<CoreErrorCode>,
    },
    /// A sign-in that does not open the system browser waits on its loopback
    /// listener; `address` is the provider's authorize address for the user
    /// to open in the browser where that account is signed in. The
    /// `signin_start` answer still comes when the sign-in ends.
    SigninLink {
        adapter_id: String,
        mode: SourceMode,
        role: AccountRole,
        address: String,
    },
    TestControlReady {
        port: u16,
    },
    Shutdown,
}

impl std::fmt::Debug for CoreCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(command_name(self))
    }
}

/// Commands accepted by the core. New features add variants, not side
/// channels. The name of each variant is in [`COMMAND_CATALOG`].
pub enum CoreCommand {
    RelayStatus {
        reply: oneshot::Sender<Result<RelayStatus, CoreError>>,
    },
    OverlayStatus {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    OverlayStart {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    OverlayRotateToken {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    /// A window frame for the hub: a reply or bot post (`response`) or a
    /// request (`cmd`). A request answers with a value.
    HubFrame {
        frame: Value,
        reply: oneshot::Sender<Result<Option<Value>, CoreError>>,
    },
    ObsConfigure {
        settings: Option<ObsSettings>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    ObsDismissNotice {
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    ObsStatus {
        reply: oneshot::Sender<Result<ObsStatus, CoreError>>,
    },
    SessionStart {
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    SessionState {
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    SessionStop {
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    /// Every known source: running, failed, and saved sources that are
    /// stopped.
    Sources {
        reply: oneshot::Sender<Result<Vec<SourceInfo>, CoreError>>,
    },
    /// One running source.
    SourceState {
        id: SourceId,
        reply: oneshot::Sender<Result<SourceState, CoreError>>,
    },
    StreamSnapshot {
        reply: oneshot::Sender<Result<StreamSnapshot, CoreError>>,
    },
    StreamEdit {
        id: SourceId,
        edit: StreamEdit,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Start one source of a registered adapter on the mode's preferred
    /// engine.
    SourceStart {
        adapter_id: String,
        mode: SourceMode,
        input: SourceInput,
        reply: oneshot::Sender<Result<SourceId, CoreError>>,
    },
    SourceStop {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Start a known source again from the mode's preferred engine: a saved
    /// source that is stopped, a source that failed, or a running one.
    SourceRestart {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Setup declarations for all registered adapters.
    AdaptersList {
        reply: oneshot::Sender<Result<Vec<AdapterInfo>, CoreError>>,
    },
    /// Parse the field and save a new source. Start it if the session is running
    /// and the source is enabled.
    SourceAdd {
        label: String,
        adapter_id: String,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        reply: oneshot::Sender<Result<SourceId, CoreError>>,
    },
    /// Parse the field and update a saved source's mode, channel and flags.
    SourceEdit {
        label: Option<String>,
        id: SourceId,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Stop and delete a saved source.
    SourceRemove {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Post text through one running source: cut to the engine's length
    /// limit, or split into parts when the engine declares a split.
    Send {
        source_id: SourceId,
        text: String,
        flags: SendFlags,
        reply: oneshot::Sender<Result<SendResult, CoreError>>,
    },
    /// Sign in one mode of an adapter. The vault and the Edge flow are T149
    /// and T157; until they land this answers `not_implemented`.
    SigninStart {
        adapter_id: String,
        mode: SourceMode,
        role: AccountRole,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Cancel a sign-in that is waiting for the user.
    SigninCancel {
        adapter_id: String,
        mode: SourceMode,
        role: AccountRole,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    SigninClientRemove {
        adapter_id: String,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Store the user's API client (id and optional secret) of an adapter in
    /// the vault. The Settings screen calls it; nothing else writes the client.
    SigninClientSet {
        adapter_id: String,
        client_id: String,
        client_secret: Option<String>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    SigninClientStatus {
        adapter_id: String,
        reply: oneshot::Sender<Result<SigninClientStatus, CoreError>>,
    },
    /// Sign out one mode of an adapter and drop its stored credential.
    Signout {
        adapter_id: String,
        mode: SourceMode,
        role: AccountRole,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Signed-in accounts of every adapter, from the credential store.
    Accounts {
        reply: oneshot::Sender<Result<Vec<Account>, CoreError>>,
    },
    MediaAdd {
        path: PathBuf,
        reply: oneshot::Sender<Result<MediaAsset, CoreError>>,
    },
    MediaList {
        reply: oneshot::Sender<Result<Vec<MediaAsset>, CoreError>>,
    },
    MediaRelink {
        id: String,
        path: PathBuf,
        reply: oneshot::Sender<Result<MediaAsset, CoreError>>,
    },
    MediaRemove {
        id: String,
        reply: oneshot::Sender<Result<bool, CoreError>>,
    },
    SettingsGet {
        key: String,
        reply: oneshot::Sender<Result<Value, CoreError>>,
    },
    SettingsSet {
        key: String,
        value: Value,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    LaunchAtLoginGet {
        reply: oneshot::Sender<Result<bool, CoreError>>,
    },
    LaunchAtLoginSet {
        enabled: bool,
        reply: oneshot::Sender<Result<bool, CoreError>>,
    },
    /// Replace the whole settings file. Test control only: it is not part of
    /// the shipped surface, so the variant, this method and the runtime arm
    /// exist only behind `test-control`.
    #[cfg(feature = "test-control")]
    SettingsReset {
        snapshot: Value,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// The last `limit` lines of the core log, oldest first.
    LogTail {
        limit: usize,
        reply: oneshot::Sender<Result<Vec<LogEntry>, CoreError>>,
    },
    Shutdown {
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
}

/// Every command name in the catalog, in the form the window and the adapters
/// use. Sorted, no duplicates.
pub const COMMAND_CATALOG: &[&str] = &[
    "accounts_list",
    "adapters_list",
    "hub_frame",
    "launch_at_login_get",
    "launch_at_login_set",
    "log_tail",
    "media_add",
    "media_list",
    "media_relink",
    "media_remove",
    "obs_configure",
    "obs_dismiss_notice",
    "obs_status",
    "overlay_rotate_token",
    "overlay_start",
    "overlay_status",
    "relay_status",
    "send",
    "session_start",
    "session_state",
    "session_stop",
    "settings_get",
    "settings_set",
    "shutdown",
    "signin_cancel",
    "signin_client_remove",
    "signin_client_set",
    "signin_client_status",
    "signin_start",
    "signout",
    "source_add",
    "source_edit",
    "source_list",
    "source_remove",
    "source_restart",
    "source_start",
    "source_state",
    "source_stop",
    "stream_edit",
    "stream_snapshot",
];

/// Every event name in the catalog, in the form a screen matches on. Sorted,
/// no duplicates.
pub const EVENT_CATALOG: &[&str] = &[
    "message",
    "obs_changed",
    "overlay_error",
    "overlay_status",
    "relay_error",
    "relay_status",
    "service_restart_required",
    "session_changed",
    "settings_changed",
    "shutdown",
    "signin_changed",
    "signin_link",
    "source_connection",
    "source_state",
    "sources_changed",
    "stream_offline",
    "stream_online",
    "stream_snapshot",
    "test_control_ready",
];

/// Cloneable handle held by the window and adapters.
#[derive(Clone)]
pub struct CoreHandle {
    commands: mpsc::UnboundedSender<CoreCommand>,
    events: broadcast::Sender<CoreEvent>,
    pub(crate) stream_demand: watch::Sender<usize>,
    #[cfg(feature = "diagnostics")]
    pub(crate) measurements:
        std::sync::Arc<std::sync::OnceLock<crate::diagnostics::HubMeasurements>>,
}

/// A stream consumer and its event cursor. Dropping this releases polling demand.
pub struct StreamSubscription {
    events: broadcast::Receiver<CoreEvent>,
    _consumer: StreamConsumer,
}

impl StreamSubscription {
    pub async fn recv(&mut self) -> Result<CoreEvent, broadcast::error::RecvError> {
        self.events.recv().await
    }
}

impl CoreHandle {
    /// Create the pair used by the runtime and its callers.
    pub fn new(
        events: broadcast::Sender<CoreEvent>,
    ) -> (Self, mpsc::UnboundedReceiver<CoreCommand>) {
        let (commands, receiver) = mpsc::unbounded_channel();
        let (stream_demand, _) = watch::channel(0);
        (
            Self {
                commands,
                events,
                stream_demand,
                #[cfg(feature = "diagnostics")]
                measurements: Default::default(),
            },
            receiver,
        )
    }

    /// A source message reached the window's chat model. This does not imply screen visibility.
    #[inline]
    pub fn chat_row_added(&self, source: SourceId) {
        #[cfg(feature = "diagnostics")]
        if let Some(measurements) = self.measurements.get() {
            measurements.update(source.0, |row| row.window_rows += 1);
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = source;
    }

    /// Subscribe to the event broadcast before issuing commands.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }

    /// Subscribe before reading `stream_snapshot`. Read again after `Lagged`
    /// and discard queued snapshots at or below the revision last read.
    pub fn subscribe_stream(&self) -> StreamSubscription {
        StreamSubscription {
            events: self.subscribe(),
            _consumer: StreamConsumer::new(&self.stream_demand),
        }
    }

    pub async fn stream_snapshot(&self) -> Result<StreamSnapshot, CoreError> {
        self.request(|reply| CoreCommand::StreamSnapshot { reply })
            .await
    }

    pub async fn stream_edit(&self, id: SourceId, edit: StreamEdit) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::StreamEdit { id, edit, reply })
            .await
    }

    /// Emit an event. No receivers is not an error.
    pub fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    /// Send a command. A closed core returns a typed error.
    pub fn send(&self, command: CoreCommand) -> Result<(), CoreError> {
        let name = command_name(&command);
        self.commands.send(command).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::NotRunning,
                serde_json::json!({ "command": name }),
            )
        })
    }

    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, CoreError>>) -> CoreCommand,
    ) -> Result<T, CoreError> {
        let (reply, receiver) = oneshot::channel();
        self.send(make(reply))?;
        receiver
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?
    }

    pub async fn relay_status(&self) -> Result<RelayStatus, CoreError> {
        self.request(|reply| CoreCommand::RelayStatus { reply })
            .await
    }

    pub async fn overlay_status(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayStatus { reply })
            .await
    }

    pub async fn overlay_start(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayStart { reply })
            .await
    }

    pub async fn overlay_rotate_token(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayRotateToken { reply })
            .await
    }

    pub async fn hub_frame(&self, frame: Value) -> Result<Option<Value>, CoreError> {
        self.request(|reply| CoreCommand::HubFrame { frame, reply })
            .await
    }

    /// Send a test chat message through the hub: Stream and every overlay show it.
    pub async fn test_message(&self, payload: Value) -> Result<(), CoreError> {
        self.hub_frame(serde_json::json!({ "cmd": "fakemsg", "value": payload }))
            .await
            .map(drop)
    }

    /// Setup declarations for all registered adapters, in registration order.
    pub async fn adapters_list(&self) -> Result<Vec<AdapterInfo>, CoreError> {
        self.request(|reply| CoreCommand::AdaptersList { reply })
            .await
    }

    /// An absent or empty password keeps the existing one. None disconnects and forgets OBS.
    pub async fn obs_configure(
        &self,
        config: Option<ObsConfig>,
        password: Option<&str>,
    ) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::ObsConfigure {
            settings: config.map(|config| ObsSettings::new(config, password)),
            reply,
        })
        .await
    }

    pub async fn obs_status(&self) -> Result<ObsStatus, CoreError> {
        self.request(|reply| CoreCommand::ObsStatus { reply }).await
    }

    pub async fn obs_dismiss_notice(&self) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::ObsDismissNotice { reply })
            .await
    }

    /// Start the enabled saved sources. A running session is left as it is.
    pub async fn session_start(&self) -> Result<SessionStatus, CoreError> {
        self.request(|reply| CoreCommand::SessionStart { reply })
            .await
    }

    pub async fn session_state(&self) -> Result<SessionStatus, CoreError> {
        self.request(|reply| CoreCommand::SessionState { reply })
            .await
    }

    /// Stop the session and its sources. An idle session is left as it is.
    pub async fn session_stop(&self) -> Result<SessionStatus, CoreError> {
        self.request(|reply| CoreCommand::SessionStop { reply })
            .await
    }

    /// Every saved or running source, lowest id first.
    pub async fn sources(&self) -> Result<Vec<SourceInfo>, CoreError> {
        self.request(|reply| CoreCommand::Sources { reply }).await
    }

    pub async fn source_state(&self, id: SourceId) -> Result<SourceState, CoreError> {
        self.request(|reply| CoreCommand::SourceState { id, reply })
            .await
    }

    pub async fn source_start(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: SourceInput,
    ) -> Result<SourceId, CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SourceStart {
            adapter_id,
            mode,
            input,
            reply,
        })
        .await
    }

    pub async fn source_stop(&self, id: SourceId) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::SourceStop { id, reply })
            .await
    }

    pub async fn source_restart(&self, id: SourceId) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::SourceRestart { id, reply })
            .await
    }

    pub async fn source_add(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
    ) -> Result<SourceId, CoreError> {
        self.source_add_named(adapter_id, mode, input, enabled, send, "")
            .await
    }

    pub async fn source_add_named(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
        label: &str,
    ) -> Result<SourceId, CoreError> {
        let adapter_id = adapter_id.to_string();
        let input = input.to_string();
        self.request(|reply| CoreCommand::SourceAdd {
            label: label.trim().to_owned(),
            adapter_id,
            mode,
            input,
            enabled,
            send,
            reply,
        })
        .await
    }

    pub async fn source_edit(
        &self,
        id: SourceId,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
    ) -> Result<(), CoreError> {
        self.source_edit_named(id, mode, input, enabled, send, None)
            .await
    }

    /// None preserves the current name when a source is retried.
    pub async fn source_edit_named(
        &self,
        id: SourceId,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
        label: Option<&str>,
    ) -> Result<(), CoreError> {
        let input = input.to_string();
        self.request(|reply| CoreCommand::SourceEdit {
            label: label.map(|name| name.trim().to_owned()),
            id,
            mode,
            input,
            enabled,
            send,
            reply,
        })
        .await
    }

    pub async fn source_remove(&self, id: SourceId) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::SourceRemove { id, reply })
            .await
    }

    /// Post text through one running source.
    pub async fn send_text(
        &self,
        source_id: SourceId,
        text: &str,
        bot: bool,
    ) -> Result<SendResult, CoreError> {
        self.post(
            source_id,
            text,
            SendFlags {
                bot,
                ..Default::default()
            },
        )
        .await
    }

    /// Start every destination before waiting for a slow channel's receipt.
    pub async fn send_to_channels(
        &self,
        sources: &[SourceId],
        text: &str,
        parent: Option<String>,
    ) -> Vec<(SourceId, Result<SendResult, CoreError>)> {
        futures_util::future::join_all(sources.iter().map(|&id| {
            let flags = SendFlags {
                bot: false,
                reply_parent: parent.clone(),
            };
            async move { (id, self.post(id, text, flags).await) }
        }))
        .await
    }

    async fn post(
        &self,
        source_id: SourceId,
        text: &str,
        flags: SendFlags,
    ) -> Result<SendResult, CoreError> {
        self.request(|reply| CoreCommand::Send {
            source_id,
            text: text.to_owned(),
            flags,
            reply,
        })
        .await
    }

    pub async fn signin_start(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        role: AccountRole,
    ) -> Result<(), CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SigninStart {
            adapter_id,
            mode,
            role,
            reply,
        })
        .await
    }

    pub async fn signin_cancel(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        role: AccountRole,
    ) -> Result<(), CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SigninCancel {
            adapter_id,
            mode,
            role,
            reply,
        })
        .await
    }

    pub async fn signin_client_remove(&self, adapter_id: &str) -> Result<(), CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SigninClientRemove { adapter_id, reply })
            .await
    }

    pub async fn signin_client_set(
        &self,
        adapter_id: &str,
        client_id: &str,
        client_secret: Option<&str>,
    ) -> Result<(), CoreError> {
        let adapter_id = adapter_id.to_string();
        let client_id = client_id.to_string();
        let client_secret = client_secret.map(str::to_string);
        self.request(|reply| CoreCommand::SigninClientSet {
            adapter_id,
            client_id,
            client_secret,
            reply,
        })
        .await
    }

    pub async fn signin_client_status(
        &self,
        adapter_id: &str,
    ) -> Result<SigninClientStatus, CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SigninClientStatus { adapter_id, reply })
            .await
    }

    pub async fn signout(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        role: AccountRole,
    ) -> Result<(), CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::Signout {
            adapter_id,
            mode,
            role,
            reply,
        })
        .await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>, CoreError> {
        self.request(|reply| CoreCommand::Accounts { reply }).await
    }

    pub async fn media_add(&self, path: &Path) -> Result<MediaAsset, CoreError> {
        let path = path.to_path_buf();
        self.request(|reply| CoreCommand::MediaAdd { path, reply })
            .await
    }

    pub async fn media_list(&self) -> Result<Vec<MediaAsset>, CoreError> {
        self.request(|reply| CoreCommand::MediaList { reply }).await
    }

    pub async fn media_relink(&self, id: &str, path: &Path) -> Result<MediaAsset, CoreError> {
        let id = id.to_string();
        let path = path.to_path_buf();
        self.request(|reply| CoreCommand::MediaRelink { id, path, reply })
            .await
    }

    pub async fn media_remove(&self, id: &str) -> Result<bool, CoreError> {
        let id = id.to_string();
        self.request(|reply| CoreCommand::MediaRemove { id, reply })
            .await
    }

    pub async fn settings_get(&self, key: &str) -> Result<Value, CoreError> {
        let key = key.to_string();
        self.request(|reply| CoreCommand::SettingsGet { key, reply })
            .await
    }

    pub async fn settings_set(&self, key: &str, value: Value) -> Result<(), CoreError> {
        let key = key.to_string();
        self.request(|reply| CoreCommand::SettingsSet { key, value, reply })
            .await
    }

    pub async fn launch_at_login_get(&self) -> Result<bool, CoreError> {
        self.request(|reply| CoreCommand::LaunchAtLoginGet { reply })
            .await
    }

    pub async fn launch_at_login_set(&self, enabled: bool) -> Result<bool, CoreError> {
        self.request(|reply| CoreCommand::LaunchAtLoginSet { enabled, reply })
            .await
    }

    /// Test control only. See [`CoreCommand::SettingsReset`].
    #[cfg(feature = "test-control")]
    pub async fn settings_reset(&self, snapshot: &Value) -> Result<(), CoreError> {
        let snapshot = snapshot.clone();
        self.request(|reply| CoreCommand::SettingsReset { snapshot, reply })
            .await
    }

    /// The last `limit` lines of the core log.
    pub async fn log_tail(&self, limit: usize) -> Result<Vec<LogEntry>, CoreError> {
        self.request(|reply| CoreCommand::LogTail { limit, reply })
            .await
    }

    pub async fn shutdown(&self) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::Shutdown { reply }).await
    }
}

/// The catalog name of a command.
pub fn command_name(command: &CoreCommand) -> &'static str {
    match command {
        CoreCommand::RelayStatus { .. } => "relay_status",
        CoreCommand::OverlayStatus { .. } => "overlay_status",
        CoreCommand::OverlayStart { .. } => "overlay_start",
        CoreCommand::OverlayRotateToken { .. } => "overlay_rotate_token",
        CoreCommand::HubFrame { .. } => "hub_frame",
        CoreCommand::ObsConfigure { .. } => "obs_configure",
        CoreCommand::ObsDismissNotice { .. } => "obs_dismiss_notice",
        CoreCommand::ObsStatus { .. } => "obs_status",
        CoreCommand::SessionStart { .. } => "session_start",
        CoreCommand::SessionState { .. } => "session_state",
        CoreCommand::SessionStop { .. } => "session_stop",
        CoreCommand::Sources { .. } => "source_list",
        CoreCommand::SourceState { .. } => "source_state",
        CoreCommand::SourceStart { .. } => "source_start",
        CoreCommand::SourceStop { .. } => "source_stop",
        CoreCommand::StreamEdit { .. } => "stream_edit",
        CoreCommand::StreamSnapshot { .. } => "stream_snapshot",
        CoreCommand::SourceRestart { .. } => "source_restart",
        CoreCommand::AdaptersList { .. } => "adapters_list",
        CoreCommand::SourceAdd { .. } => "source_add",
        CoreCommand::SourceEdit { .. } => "source_edit",
        CoreCommand::SourceRemove { .. } => "source_remove",
        CoreCommand::Send { .. } => "send",
        CoreCommand::SigninStart { .. } => "signin_start",
        CoreCommand::SigninCancel { .. } => "signin_cancel",
        CoreCommand::SigninClientRemove { .. } => "signin_client_remove",
        CoreCommand::SigninClientSet { .. } => "signin_client_set",
        CoreCommand::SigninClientStatus { .. } => "signin_client_status",
        CoreCommand::Signout { .. } => "signout",
        CoreCommand::Accounts { .. } => "accounts_list",
        CoreCommand::MediaAdd { .. } => "media_add",
        CoreCommand::MediaList { .. } => "media_list",
        CoreCommand::MediaRelink { .. } => "media_relink",
        CoreCommand::MediaRemove { .. } => "media_remove",
        CoreCommand::SettingsGet { .. } => "settings_get",
        CoreCommand::SettingsSet { .. } => "settings_set",
        CoreCommand::LaunchAtLoginGet { .. } => "launch_at_login_get",
        CoreCommand::LaunchAtLoginSet { .. } => "launch_at_login_set",
        #[cfg(feature = "test-control")]
        CoreCommand::SettingsReset { .. } => "settings_reset",
        CoreCommand::LogTail { .. } => "log_tail",
        CoreCommand::Shutdown { .. } => "shutdown",
    }
}

/// The catalog name of an event.
pub fn event_name(event: &CoreEvent) -> &'static str {
    match event {
        CoreEvent::RelayStatus { .. } => "relay_status",
        CoreEvent::RelayError { .. } => "relay_error",
        CoreEvent::OverlayStatus { .. } => "overlay_status",
        CoreEvent::OverlayError { .. } => "overlay_error",
        CoreEvent::SettingsChanged { .. } => "settings_changed",
        CoreEvent::ServiceRestartRequired { .. } => "service_restart_required",
        CoreEvent::ObsChanged { .. } => "obs_changed",
        CoreEvent::SessionChanged { .. } => "session_changed",
        CoreEvent::SourceState { .. } => "source_state",
        CoreEvent::SourceConnection { .. } => "source_connection",
        CoreEvent::SourcesChanged => "sources_changed",
        CoreEvent::StreamSnapshot { .. } => "stream_snapshot",
        CoreEvent::StreamOnline { .. } => "stream_online",
        CoreEvent::StreamOffline { .. } => "stream_offline",
        CoreEvent::Message { .. } => "message",
        CoreEvent::SigninChanged { .. } => "signin_changed",
        CoreEvent::SigninLink { .. } => "signin_link",
        CoreEvent::TestControlReady { .. } => "test_control_ready",
        CoreEvent::Shutdown => "shutdown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One dummy instance of each catalog command, so the name table and the
    /// catalog cannot drift apart.
    fn sample_command(name: &str) -> CoreCommand {
        match name {
            "media_add" => CoreCommand::MediaAdd {
                path: "fixture.png".into(),
                reply: oneshot::channel().0,
            },
            "media_list" => CoreCommand::MediaList {
                reply: oneshot::channel().0,
            },
            "media_relink" => CoreCommand::MediaRelink {
                id: "asset_fixture".into(),
                path: "fixture.wav".into(),
                reply: oneshot::channel().0,
            },
            "media_remove" => CoreCommand::MediaRemove {
                id: "asset_fixture".into(),
                reply: oneshot::channel().0,
            },
            "relay_status" => CoreCommand::RelayStatus {
                reply: oneshot::channel().0,
            },
            "overlay_status" => CoreCommand::OverlayStatus {
                reply: oneshot::channel().0,
            },
            "overlay_start" => CoreCommand::OverlayStart {
                reply: oneshot::channel().0,
            },
            "overlay_rotate_token" => CoreCommand::OverlayRotateToken {
                reply: oneshot::channel().0,
            },
            "hub_frame" => CoreCommand::HubFrame {
                frame: Value::Null,
                reply: oneshot::channel().0,
            },
            "obs_configure" => CoreCommand::ObsConfigure {
                settings: None,
                reply: oneshot::channel().0,
            },
            "obs_dismiss_notice" => CoreCommand::ObsDismissNotice {
                reply: oneshot::channel().0,
            },
            "obs_status" => CoreCommand::ObsStatus {
                reply: oneshot::channel().0,
            },
            "session_start" => CoreCommand::SessionStart {
                reply: oneshot::channel().0,
            },
            "session_state" => CoreCommand::SessionState {
                reply: oneshot::channel().0,
            },
            "session_stop" => CoreCommand::SessionStop {
                reply: oneshot::channel().0,
            },
            "source_list" => CoreCommand::Sources {
                reply: oneshot::channel().0,
            },
            "source_state" => CoreCommand::SourceState {
                id: SourceId(1),
                reply: oneshot::channel().0,
            },
            "source_start" => CoreCommand::SourceStart {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                input: SourceInput::Username("test".into()),
                reply: oneshot::channel().0,
            },
            "source_stop" => CoreCommand::SourceStop {
                id: SourceId(1),
                reply: oneshot::channel().0,
            },
            "stream_edit" => CoreCommand::StreamEdit {
                id: SourceId(1),
                edit: StreamEdit {
                    title: Some("Title".into()),
                    ..Default::default()
                },
                reply: oneshot::channel().0,
            },
            "stream_snapshot" => CoreCommand::StreamSnapshot {
                reply: oneshot::channel().0,
            },
            "source_restart" => CoreCommand::SourceRestart {
                id: SourceId(1),
                reply: oneshot::channel().0,
            },
            "adapters_list" => CoreCommand::AdaptersList {
                reply: oneshot::channel().0,
            },
            "source_add" => CoreCommand::SourceAdd {
                label: String::new(),
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                input: "test_channel".into(),
                enabled: true,
                send: true,
                reply: oneshot::channel().0,
            },
            "source_edit" => CoreCommand::SourceEdit {
                label: None,
                id: SourceId(1),
                mode: SourceMode::Api,
                input: "test_channel".into(),
                enabled: true,
                send: true,
                reply: oneshot::channel().0,
            },
            "source_remove" => CoreCommand::SourceRemove {
                id: SourceId(1),
                reply: oneshot::channel().0,
            },
            "send" => CoreCommand::Send {
                source_id: SourceId(1),
                text: String::new(),
                flags: SendFlags::default(),
                reply: oneshot::channel().0,
            },
            "signin_start" => CoreCommand::SigninStart {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                role: AccountRole::Main,
                reply: oneshot::channel().0,
            },
            "signin_cancel" => CoreCommand::SigninCancel {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                role: AccountRole::Main,
                reply: oneshot::channel().0,
            },
            "signin_client_remove" => CoreCommand::SigninClientRemove {
                adapter_id: "test".into(),
                reply: oneshot::channel().0,
            },
            "signin_client_set" => CoreCommand::SigninClientSet {
                adapter_id: "test".into(),
                client_id: String::new(),
                client_secret: None,
                reply: oneshot::channel().0,
            },
            "signin_client_status" => CoreCommand::SigninClientStatus {
                adapter_id: "test".into(),
                reply: oneshot::channel().0,
            },
            "signout" => CoreCommand::Signout {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                role: AccountRole::Main,
                reply: oneshot::channel().0,
            },
            "accounts_list" => CoreCommand::Accounts {
                reply: oneshot::channel().0,
            },
            "settings_get" => CoreCommand::SettingsGet {
                key: "probe".into(),
                reply: oneshot::channel().0,
            },
            "settings_set" => CoreCommand::SettingsSet {
                key: "probe".into(),
                value: Value::Bool(true),
                reply: oneshot::channel().0,
            },
            "launch_at_login_get" => CoreCommand::LaunchAtLoginGet {
                reply: oneshot::channel().0,
            },
            "launch_at_login_set" => CoreCommand::LaunchAtLoginSet {
                enabled: true,
                reply: oneshot::channel().0,
            },
            #[cfg(feature = "test-control")]
            "settings_reset" => CoreCommand::SettingsReset {
                snapshot: Value::Null,
                reply: oneshot::channel().0,
            },
            "log_tail" => CoreCommand::LogTail {
                limit: 10,
                reply: oneshot::channel().0,
            },
            "shutdown" => CoreCommand::Shutdown {
                reply: oneshot::channel().0,
            },
            other => panic!("catalog names no command called {other}"),
        }
    }

    /// One dummy instance of each catalog event.
    fn sample_event(name: &str) -> CoreEvent {
        let status = RelayStatus {
            running: false,
            host: "127.0.0.1".into(),
            port: 0,
            clients: 0,
            widgets: vec![],
        };
        match name {
            "relay_status" => CoreEvent::RelayStatus { status },
            "relay_error" => CoreEvent::RelayError {
                code: CoreErrorCode::PortInUse,
                port: 0,
            },
            "overlay_status" => CoreEvent::OverlayStatus {
                status: OverlayStatus {
                    running: false,
                    host: "127.0.0.1".into(),
                    port: 0,
                    has_token: false,
                },
            },
            "overlay_error" => CoreEvent::OverlayError {
                code: CoreErrorCode::PortInUse,
                port: 0,
            },
            "settings_changed" => CoreEvent::SettingsChanged {
                key: "probe".into(),
            },
            "service_restart_required" => CoreEvent::ServiceRestartRequired {
                key: "localWebSocket.port".into(),
                port: 3456,
            },
            "obs_changed" => CoreEvent::ObsChanged {
                status: ObsStatus::default(),
            },
            "session_changed" => CoreEvent::SessionChanged {
                status: SessionStatus::default(),
            },
            "source_state" => CoreEvent::SourceState {
                info: SourceInfo {
                    label: String::new(),
                    id: SourceId(1),
                    adapter_id: "test".into(),
                    mode: SourceMode::Api,
                    engine: Some(crate::adapter::Engine::Api),
                    input: SourceInput::Username("test".into()),
                    state: SourceState::Connected,
                    enabled: true,
                    send: true,
                    can_send: true,
                },
            },
            "source_connection" => CoreEvent::SourceConnection {
                source_id: SourceId(1),
                connection: "events".into(),
                available: false,
            },
            "sources_changed" => CoreEvent::SourcesChanged,
            "stream_snapshot" => CoreEvent::StreamSnapshot {
                snapshot: StreamSnapshot::default(),
            },
            "stream_online" => CoreEvent::StreamOnline {
                source_id: SourceId(1),
            },
            "stream_offline" => CoreEvent::StreamOffline {
                source_id: SourceId(1),
            },
            "message" => CoreEvent::Message {
                source_id: Some(1),
                payload: serde_json::json!({ "chatmessage": "hello", "out": 4 }),
            },
            "signin_changed" => CoreEvent::SigninChanged {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                role: AccountRole::Bot,
                signed_in: true,
                code: None,
            },
            "signin_link" => CoreEvent::SigninLink {
                adapter_id: "test".into(),
                mode: SourceMode::Api,
                role: AccountRole::Bot,
                address: "https://auth.test.invalid/authorize?state=x".into(),
            },
            "test_control_ready" => CoreEvent::TestControlReady { port: 0 },
            "shutdown" => CoreEvent::Shutdown,
            other => panic!("catalog names no event called {other}"),
        }
    }

    /// Every serialized event, with each source state and each input kind,
    /// is valid under `$defs/event` of the contract schema. A new state or
    /// input kind does not compile until it has a sample here.
    #[test]
    fn every_serialized_event_is_valid_under_the_schema() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../../contract/schema/core-handle.schema.json"
        ))
        .expect("core-handle.schema.json parses");
        let event_schema = serde_json::json!({
            "$schema": schema["$schema"],
            "$defs": schema["$defs"],
            "$ref": "#/$defs/event",
        });
        let validator = jsonschema::validator_for(&event_schema).expect("schema compiles");

        let states = [
            SourceState::Connecting,
            SourceState::Connected,
            SourceState::Switched {
                from: crate::adapter::Engine::SiteProtocol,
                to: crate::adapter::Engine::Page,
                code: CoreErrorCode::ConnectFailed,
                lost: vec![],
            },
            SourceState::Switched {
                from: crate::adapter::Engine::SiteProtocol,
                to: crate::adapter::Engine::Page,
                code: CoreErrorCode::ConnectionLost,
                lost: vec![crate::adapter::Capability::CaptureUserId],
            },
            SourceState::Reconnecting {
                code: CoreErrorCode::ConnectionLost,
            },
            SourceState::Error {
                code: CoreErrorCode::AdapterMissing,
            },
            SourceState::Stopped,
        ];
        let inputs = [
            SourceInput::Username("test".into()),
            SourceInput::Url("https://example.test/chat".into()),
            SourceInput::VideoId("test".into()),
        ];
        for state in &states {
            match state {
                SourceState::Connecting
                | SourceState::Connected
                | SourceState::Reconnecting { .. }
                | SourceState::Switched { .. }
                | SourceState::Error { .. }
                | SourceState::Stopped => {}
            }
        }
        for input in &inputs {
            match input {
                SourceInput::Username(_) | SourceInput::Url(_) | SourceInput::VideoId(_) => {}
            }
        }

        let mut events: Vec<CoreEvent> = EVENT_CATALOG
            .iter()
            .map(|name| sample_event(name))
            .collect();
        for state in &states {
            for input in &inputs {
                events.push(CoreEvent::SourceState {
                    info: SourceInfo {
                        label: String::new(),
                        id: SourceId(1),
                        adapter_id: "test".into(),
                        mode: SourceMode::Website,
                        engine: Some(crate::adapter::Engine::Page),
                        input: input.clone(),
                        state: state.clone(),
                        enabled: true,
                        send: false,
                        can_send: false,
                    },
                });
            }
        }
        // A saved source whose adapter is not registered has no engine.
        events.push(CoreEvent::SourceState {
            info: SourceInfo {
                label: String::new(),
                id: SourceId(1),
                adapter_id: "missing".into(),
                mode: SourceMode::Api,
                engine: None,
                input: SourceInput::Username("test".into()),
                state: SourceState::Error {
                    code: CoreErrorCode::AdapterMissing,
                },
                enabled: true,
                send: true,
                can_send: false,
            },
        });
        // A stream source with every capability and every field filled.
        events.push(CoreEvent::StreamSnapshot {
            snapshot: StreamSnapshot {
                revision: 1,
                viewers_total: 3,
                partial: false,
                sources: vec![crate::stream::StreamSource {
                    source_id: SourceId(1),
                    adapter_id: "test".into(),
                    stream: crate::stream::StreamCapabilities {
                        read: vec![crate::stream::StreamField::Thumbnail],
                        edit: vec![crate::stream::StreamEditField::Thumbnail],
                        labels: vec!["Gambling".into()],
                        thumbnail_max_bytes: Some(1024),
                    },
                    fields: crate::stream::StreamFields {
                        live: Some(true),
                        title: Some("Title".into()),
                        category: Some("Category".into()),
                        tags: Some(vec!["tag".into()]),
                        viewers: Some(3),
                        started_at: Some("2026-01-01T10:00:00Z".into()),
                        description: Some("Description".into()),
                        language: Some("en".into()),
                        visibility: Some(crate::stream::StreamVisibility::Unlisted),
                        likes: Some(7),
                        labels: Some(vec!["Gambling".into()]),
                        branded: Some(false),
                        thumbnail: Some("https://example.test/preview.jpg".into()),
                    },
                }],
            },
        });
        for event in events {
            let wire = serde_json::to_value(&event).unwrap();
            let errors: Vec<String> = validator
                .iter_errors(&wire)
                .map(|error| format!("{}: {error}", error.instance_path))
                .collect();
            assert!(
                errors.is_empty(),
                "{wire} is not valid: {}",
                errors.join("; ")
            );
        }
    }

    /// The launch-at-login and service-port fixtures speak the schema:
    /// requests are commands, events are events, errors are error codes.
    #[test]
    fn os_fixtures_are_valid_under_the_schema() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../../contract/schema/core-handle.schema.json"
        ))
        .expect("core-handle.schema.json parses");
        let validator_for = |name: &str| {
            jsonschema::validator_for(&serde_json::json!({
                "$schema": schema["$schema"],
                "$defs": schema["$defs"],
                "$ref": format!("#/$defs/{name}"),
            }))
            .expect("schema compiles")
        };
        let (command, event, code) = (
            validator_for("command"),
            validator_for("event"),
            validator_for("error_code"),
        );
        let fixtures = [
            include_str!("../../../../contract/fixtures-core-handle/os/launch_at_login.json"),
            include_str!("../../../../contract/fixtures-core-handle/os/service_ports.json"),
        ];
        let mut events = Vec::new();
        for fixture in fixtures {
            let steps: Vec<Value> = serde_json::from_str(fixture).expect("fixture parses");
            for step in &steps {
                assert!(command.is_valid(&step["request"]), "{step}");
                let name = step["request"]["command"].as_str().unwrap();
                match (step.get("answer"), step.get("error")) {
                    (Some(answer), None) if name == "settings_set" => assert!(answer.is_null()),
                    (Some(answer), None) => assert!(answer.is_boolean(), "{step}"),
                    (None, Some(error)) => assert!(code.is_valid(&error["code"]), "{step}"),
                    _ => panic!("one answer or one error: {step}"),
                }
                for item in step["events"].as_array().into_iter().flatten() {
                    assert!(event.is_valid(item), "{item}");
                    events.push(item["event"].as_str().unwrap().to_string());
                }
            }
        }
        for name in ["service_restart_required", "relay_error", "overlay_error"] {
            assert!(events.iter().any(|event| event == name), "{name}");
        }
    }

    #[test]
    fn every_catalog_command_round_trips_through_its_variant() {
        for name in COMMAND_CATALOG {
            assert_eq!(&command_name(&sample_command(name)), name);
        }
    }

    #[test]
    fn every_catalog_event_round_trips_through_its_variant() {
        for name in EVENT_CATALOG {
            assert_eq!(&event_name(&sample_event(name)), name);
        }
    }

    /// A serialized event carries its catalog name in `event`, as the schema
    /// gives it.
    #[test]
    fn every_event_serializes_under_its_catalog_name() {
        for name in EVENT_CATALOG {
            let wire = serde_json::to_value(sample_event(name)).unwrap();
            assert_eq!(wire["event"], Value::from(*name));
        }
    }

    #[test]
    fn every_catalog_name_is_snake_case() {
        for name in COMMAND_CATALOG.iter().chain(EVENT_CATALOG) {
            assert!(crate::names::is_snake_case(name), "{name}");
        }
    }

    /// The contract schema names the same commands and events as the catalog.
    #[test]
    fn the_contract_schema_names_the_catalog() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../../contract/schema/core-handle.schema.json"
        ))
        .expect("core-handle.schema.json parses");
        let names = |kind: &str, field: &str| {
            let mut names: Vec<String> = schema["$defs"][kind]["oneOf"]
                .as_array()
                .expect("oneOf list")
                .iter()
                .map(|entry| {
                    let entry = entry["$ref"].as_str().map_or(entry, |reference| {
                        schema
                            .pointer(reference.trim_start_matches('#'))
                            .expect("local reference")
                    });
                    entry["properties"][field]["const"]
                        .as_str()
                        .expect("const name")
                        .to_string()
                })
                .collect();
            names.sort_unstable();
            names
        };
        assert_eq!(names("command", "command"), COMMAND_CATALOG);
        assert_eq!(names("event", "event"), EVENT_CATALOG);
        let closed_set = |def: &str| -> Vec<String> {
            schema["$defs"][def]["enum"]
                .as_array()
                .expect("enum list")
                .iter()
                .map(|value| value.as_str().expect("name").to_string())
                .collect()
        };
        let codes: Vec<&str> = CoreErrorCode::ALL
            .iter()
            .map(|code| code.as_str())
            .collect();
        assert_eq!(closed_set("error_code"), codes);
        let engines: Vec<&str> = crate::adapter::Engine::ALL
            .iter()
            .map(|engine| engine.as_str())
            .collect();
        assert_eq!(closed_set("engine"), engines);
        let modes: Vec<&str> = SourceMode::ALL.iter().map(|mode| mode.as_str()).collect();
        assert_eq!(closed_set("mode"), modes);
        let media_kinds: Vec<_> = crate::media::MediaKind::ALL
            .iter()
            .map(|kind| kind.as_str())
            .collect();
        assert_eq!(closed_set("media_kind"), media_kinds);
    }

    #[test]
    fn the_catalog_is_sorted_and_has_no_duplicates() {
        for catalog in [COMMAND_CATALOG, EVENT_CATALOG] {
            let mut sorted = catalog.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(catalog, sorted.as_slice());
        }
    }

    #[tokio::test]
    async fn commands_and_events_are_typed() {
        let (events, _) = broadcast::channel(8);
        let (handle, mut receiver) = CoreHandle::new(events);
        let mut subscription = handle.subscribe();

        let (reply, result) = oneshot::channel();
        handle
            .send(CoreCommand::SettingsSet {
                key: "probe".into(),
                value: Value::Bool(true),
                reply,
            })
            .unwrap();
        let command = receiver.recv().await.unwrap();
        match command {
            CoreCommand::SettingsSet { key, value, reply } => {
                assert_eq!(key, "probe");
                assert_eq!(value, Value::Bool(true));
                reply.send(Ok(())).unwrap();
            }
            _ => panic!("wrong command"),
        }
        assert!(result.await.unwrap().is_ok());

        handle.emit(CoreEvent::SettingsChanged {
            key: "probe".into(),
        });
        assert_eq!(
            subscription.recv().await.unwrap(),
            CoreEvent::SettingsChanged {
                key: "probe".into()
            }
        );
    }

    #[tokio::test]
    async fn closed_core_returns_error_instead_of_panicking() {
        let (events, _) = broadcast::channel(8);
        let (handle, receiver) = CoreHandle::new(events);
        drop(receiver);
        assert_eq!(
            handle.settings_get("x").await.unwrap_err().code,
            CoreErrorCode::NotRunning
        );
    }
}
