//! The adapter contract from `docs/PLATFORMS.md` (Adapter contract, Registry,
//! Website transport).
//!
//! An adapter declares what its platform supports: modes, the engines of each
//! mode in order of preference, capabilities per mode and engine, the Website
//! platform data, the sign-in data, and a site-protocol module where the
//! platform has one. A function reads the declaration through the registry and
//! never compares a platform name.

use crate::error::{CoreError, CoreErrorCode};
use crate::stream::{
    StreamCapabilities, StreamEdit, StreamEditField, StreamFields, StreamOperation,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};

/// Type alias for the send channel to reduce type complexity.
type SendChannel =
    mpsc::UnboundedSender<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>;

string_enum! {
    /// Support level (`docs/PLATFORMS.md`, Support levels).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Support {
        Tested = "tested",
        Limited = "limited",
    }
}

string_enum! {
    /// How the saved source field is read (`input.kind`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum InputKind {
        Handle = "handle",
        Url = "url",
        HandleOrUrl = "handle_or_url",
    }
}

string_enum! {
    /// A capture mode.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum SourceMode {
        Website = "website",
        Api = "api",
    }
}

string_enum! {
    /// A transport engine (`docs/PLATFORMS.md`, Website transport, Engines).
    ///
    /// The core knows the engine kinds, because each one has a contract of its
    /// own. No engine implementation name appears here: an adapter declares which
    /// kinds it runs and in which order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub enum Engine {
        /// The platform's API, on the shared HTTP and WebSocket kit.
        Api = "api",
        /// A hidden page runs the capture script; send inserts text in the page.
        Page = "page",
        /// Rust speaks the website's own chat protocol with the website session.
        SiteProtocol = "site_protocol",
    }
}

/// What `input.parse` returns (`docs/PLATFORMS.md`, Adapter contract).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceInput {
    Username(String),
    Url(String),
    VideoId(String),
}

/// The saved channel of a source, for display and for a restart. It holds data,
/// never interface text.
impl SourceInput {
    /// The value as it was saved, without its kind.
    pub fn value(&self) -> &str {
        match self {
            Self::Username(value) | Self::Url(value) | Self::VideoId(value) => value,
        }
    }
}

/// The chat an adapter captures.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptureCapabilities {
    pub chat: bool,
    /// Event names the adapter captures. An empty list declares no events.
    pub events: Vec<String>,
    /// Modes that carry a stable `userid`.
    pub user_id: Vec<SourceMode>,
}

/// Sending, with the platform length limit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SendCapabilities {
    pub max_length: Option<usize>,
    /// A text over `max_length` goes out as parts (`crate::split`); without
    /// it the text is cut at the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SendSplit>,
}

/// How the hub splits a long text into parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendSplit {
    /// Command prefixes, such as `"/me "`, that a text keeps on every part.
    pub kept_prefixes: Vec<String>,
}

/// Sign-in routes the adapter offers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SigninCapabilities {
    pub website: bool,
    pub api: bool,
}

string_enum! {
    /// A capability a function checks through `Registry::can`: a path of
    /// snake-case field names of [`Capabilities`], joined by `.` for nesting
    /// (`docs/CONTRACT.md`, Names).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Capability {
        /// The mode runs on the engine.
        Modes = "modes",
        Send = "send",
        SendMaxLength = "send.max_length",
        CaptureChat = "capture.chat",
        CaptureEvents = "capture.events",
        CaptureUserId = "capture.user_id",
        SigninWebsite = "signin.website",
        SigninApi = "signin.api",
        Stream = "stream",
    }
}

/// The declared capabilities of one adapter for a specific mode and engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub capture: CaptureCapabilities,
    /// `send` is `None` when the adapter cannot post in this mode and engine.
    pub send: Option<SendCapabilities>,
    pub signin: SigninCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamCapabilities>,
}

impl Capabilities {
    /// `send.max_length`, or no limit when the adapter declares no length.
    pub fn max_length(&self) -> Option<usize> {
        self.send.as_ref().and_then(|send| send.max_length)
    }
}

/// The chat page a Website-mode engine opens, as data (`docs/PLATFORMS.md`,
/// Website transport).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebsiteChat {
    /// Chat address with `{channel}` where the parsed input is inserted.
    pub address: &'static str,
    /// Capture script installed at document start by the page engine.
    pub capture_script: &'static str,
}

/// How the page engine sends a message in the chat page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submit {
    /// Press a key while the input is focused, for example `Enter`.
    Key(&'static str),
    /// Click the element that submits the input.
    Click(&'static str),
}

/// Where and how the page engine inserts text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertInto {
    /// Selector of the text input.
    pub input_selector: &'static str,
    pub submit: Submit,
}

/// Everything a Website-mode page engine needs from the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebsiteData {
    /// Reopen the account page after a temporary failure or an offline channel.
    pub retry_chat: bool,
    pub chat: WebsiteChat,
    pub insert: InsertInto,
    /// Optional async expression taking the bound channel and returning a
    /// `StreamFields` report.
    pub stream_script: Option<&'static str>,
    /// The fields the stream script reads.
    pub stream_read: &'static [crate::stream::StreamField],
}

/// Website sign-in data (`docs/PLATFORMS.md`, Website transport, Sign-in).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebsiteSignin {
    pub signin_address: &'static str,
    /// The site the session cookies belong to; its subdomains count.
    pub cookie_domain: &'static str,
    /// The cookie the website sets only for a signed-in account. Without it
    /// the sign-in window was closed before the user signed in.
    pub session_cookie: &'static str,
    /// How to ask the website who is signed in, when the platform has a way.
    pub account_check: Option<AccountCheck>,
}

/// An account check: a GET to `address` with `Authorization: <auth_scheme>
/// <value of auth_cookie>`. The JSON answer holds the account id and name at
/// the JSON pointers `id` and `name`. A refused answer (401, 403) means the
/// session has expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountCheck {
    pub address: &'static str,
    pub auth_cookie: &'static str,
    pub auth_scheme: &'static str,
    pub id: &'static str,
    pub name: &'static str,
}

/// How the token of an API sign-in comes back (RFC 6749).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthGrant {
    /// The token comes back in the URL fragment (`response_type=token`).
    Implicit,
    /// A code comes back in the query and is traded for a token, with PKCE
    /// (S256) and the client secret when the vault holds one.
    CodePkce,
}

/// The loopback address the provider redirects to. The listener binds
/// 127.0.0.1 on `port`; `host` is the name in the redirect address, as the
/// client registration at the provider spells it. Port 0 takes a free port,
/// for a provider that accepts any loopback port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loopback {
    pub host: &'static str,
    pub port: u16,
    pub path: &'static str,
}

impl Loopback {
    /// Use the bound port when known, or a template for an unbound dynamic port.
    pub(crate) fn redirect_address(self, port: u16) -> String {
        let port = if port == 0 {
            "{port}".into()
        } else {
            port.to_string()
        };
        format!("http://{}:{port}{}", self.host, self.path)
    }
}

/// API sign-in data for the OAuth loopback kit. The client id and secret are
/// not here: the user stores them, and the kit reads them from the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiSignin {
    pub grant: OAuthGrant,
    pub loopback: Loopback,
    pub authorize_address: &'static str,
    /// The token address of the code grant; `None` for the implicit grant.
    pub token_address: Option<&'static str>,
    pub scopes: &'static [&'static str],
    /// Extra fields of the authorize address, for example a request for a
    /// refresh token.
    pub authorize_params: &'static [(&'static str, &'static str)],
}

string_enum! {
    /// The account an API credential belongs to. Every adapter with API
    /// sign-in has the `main` account; an adapter that posts bot messages
    /// from a second account declares the `bot` account too.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub enum AccountRole {
        #[default]
        Main = "main",
        Bot = "bot",
    }
}

/// The sign-in data of one adapter, per mode and API account role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SigninData {
    pub website: Option<WebsiteSignin>,
    /// API sign-in of the `main` account.
    pub api: Option<ApiSignin>,
    /// API sign-in of the `bot` account, when the adapter declares one.
    pub api_bot: Option<ApiSignin>,
}

impl AccountRole {
    /// True when a sign-in of this role opens the system browser. A `bot`
    /// sign-in gives its authorize address to the caller instead: the user
    /// opens it in the browser where the bot account is signed in.
    pub fn opens_browser(self) -> bool {
        self == Self::Main
    }
}

impl SigninData {
    /// The API sign-in of one account role, when the adapter declares it.
    pub fn api_for(&self, role: AccountRole) -> Option<ApiSignin> {
        match role {
            AccountRole::Main => self.api,
            AccountRole::Bot => self.api_bot,
        }
    }

    /// The API account roles the adapter declares, `main` first.
    pub fn api_roles(&self) -> Vec<AccountRole> {
        AccountRole::ALL
            .iter()
            .copied()
            .filter(|role| self.api_for(*role).is_some())
            .collect()
    }
}

string_enum! {
    /// A field the adapter exposes in Platform apps.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ApiClientField {
        ClientId = "client_id",
        ClientSecret = "client_secret",
    }
}

/// What travels with an outgoing message beside its text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SendFlags {
    /// The message comes from a bot, not from the operator.
    pub bot: bool,
    /// Original platform message id, when the adapter supports native replies.
    pub reply_parent: Option<String>,
}

/// A source identifier assigned by the hub when a source starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceId(pub u64);

/// Where a running source stands. Coded data only: the interface maps the code
/// to text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SourceState {
    Connecting,
    Connected,
    /// The source moved to another engine of the same mode. `lost` names the
    /// capabilities the new engine does not declare.
    Switched {
        from: Engine,
        to: Engine,
        code: CoreErrorCode,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lost: Vec<Capability>,
    },
    /// The engine lost its connection and reconnects; `code` says why. The
    /// next `connected` ends it.
    Reconnecting {
        code: CoreErrorCode,
    },
    /// The source stopped because no engine of the mode is available.
    Error {
        code: CoreErrorCode,
    },
    /// A saved source that is not running.
    Stopped,
}

/// One saved or running source as `CoreHandle` reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub id: SourceId,
    /// Local row name. Never include it in wire events.
    #[serde(skip)]
    pub label: String,
    pub adapter_id: String,
    pub mode: SourceMode,
    /// The engine the source runs or last ran on; `None` when the source has
    /// no engine, as a saved source whose adapter is not registered.
    pub engine: Option<Engine>,
    pub input: SourceInput,
    pub state: SourceState,
    pub enabled: bool,
    pub send: bool,
    pub can_send: bool,
}

/// What an engine reports through its sink.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceSignal {
    /// A captured payload for the hub.
    Payload(Value),
    /// The platform removed messages: `{type, id}` one message, `{type,
    /// chatname}` every message of one user, `{type}` every message of the
    /// platform. The hub forwards it as a `{ delete }` frame.
    Delete(Value),
    /// The engine reached the chat.
    Connected,
    /// The engine lost its connection and reconnects by itself.
    Lost(CoreError),
    /// Full stream state from a push, refresh or confirmed edit.
    Stream {
        fields: StreamFields,
        poll: Option<u64>,
    },
    /// An auxiliary connection changed availability independently of chat.
    Connection {
        connection: &'static str,
        available: bool,
    },
    /// The engine cannot go on. The source runner moves the source to the
    /// next engine of its mode or stops it with this code.
    Failed(CoreError),
    /// The engine found the channel the source reads, as the platform
    /// names it (an API sign-in gives the channel). The runner saves it as
    /// the source's input; the running source goes on.
    Bound(SourceInput),
}

/// One signal with the source, the engine and the launch that sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct Ingest {
    pub source_id: SourceId,
    pub engine: Engine,
    /// The start of the source that made the sink. The runner drops a signal
    /// of a start it stopped, so an old instance never publishes.
    pub launch: u64,
    pub signal: SourceSignal,
    /// When the sink queued the signal, for the opt-in test recorder.
    #[cfg(feature = "diagnostics")]
    pub(crate) queued_at: std::time::Instant,
}

/// The sink an engine uses to reach the hub: payloads and its own state.
/// It carries the source id and the engine, so the hub knows where each
/// signal came from.
#[derive(Clone)]
pub struct SourceSink {
    source_id: SourceId,
    engine: Engine,
    launch: u64,
    started: std::time::Instant,
    ingest_tx: mpsc::UnboundedSender<Ingest>,
    #[cfg(feature = "diagnostics")]
    measurements: Option<crate::diagnostics::HubMeasurements>,
}

impl SourceSink {
    pub fn new(
        source_id: SourceId,
        engine: Engine,
        launch: u64,
        ingest_tx: mpsc::UnboundedSender<Ingest>,
    ) -> Self {
        Self {
            source_id,
            engine,
            launch,
            started: std::time::Instant::now(),
            ingest_tx,
            #[cfg(feature = "diagnostics")]
            measurements: None,
        }
    }

    /// Count queued payloads at the producer, for the opt-in test recorder.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn measured(
        mut self,
        measurements: Option<crate::diagnostics::HubMeasurements>,
    ) -> Self {
        self.measurements = measurements;
        self
    }

    /// The only ingest path: push a payload with the source's tid already set.
    pub fn push(&self, mut payload: Value) {
        payload["tid"] = Value::from(self.source_id.0);
        self.signal(SourceSignal::Payload(payload));
    }

    /// Report that the platform removed messages (a moderator deleted one,
    /// timed out or banned a user, or cleared the chat).
    pub fn delete(&self, data: Value) {
        self.signal(SourceSignal::Delete(data));
    }

    /// Save the channel the engine found as the source's input.
    pub fn bound(&self, input: SourceInput) {
        self.signal(SourceSignal::Bound(input));
    }

    /// Report that the engine reached the chat.
    pub fn connected(&self) {
        self.signal(SourceSignal::Connected);
    }

    pub fn stream_state(&self, fields: StreamFields) {
        self.signal(SourceSignal::Stream { fields, poll: None });
    }

    pub(crate) fn stream_polled(&self, fields: StreamFields, poll: u64) {
        self.signal(SourceSignal::Stream {
            fields,
            poll: Some(poll),
        });
    }

    /// Report that the engine lost its connection and reconnects; a later
    /// `connected` reports the recovery.
    pub fn lost(&self, error: CoreError) {
        self.signal(SourceSignal::Lost(error));
    }

    /// Report auxiliary connection health without changing the chat state.
    pub fn connection(&self, connection: &'static str, available: bool) {
        self.signal(SourceSignal::Connection {
            connection,
            available,
        });
    }

    /// Report that the engine cannot go on, with a reason code.
    pub fn failed(&self, error: CoreError) {
        self.signal(SourceSignal::Failed(error));
    }

    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    /// Count a valid chat response even when it contains no new messages.
    #[inline]
    pub fn chat_response(&self) {
        #[cfg(feature = "diagnostics")]
        if let Some(measurements) = &self.measurements {
            measurements.response(self.source_id.0);
        }
    }

    /// Keep the scheduled delay and the recorded retry in sync.
    pub async fn wait_to_retry(&self, delay: std::time::Duration) {
        #[cfg(feature = "diagnostics")]
        if let Some(measurements) = &self.measurements {
            let mut retry = 0;
            measurements.update(self.source_id.0, |row| {
                row.retries += 1;
                retry = row.retries;
            });
            log::info!(
                "code=connection source={} launch={} step=retry retry={retry} delay_ms={}",
                self.source_id.0,
                self.launch,
                delay.as_millis()
            );
        }
        tokio::time::sleep(delay).await;
    }

    /// Connection milestones only. Never format a payload or provider text.
    pub fn progress(&self, step: &'static str) {
        log::info!(
            "code=connection source={} launch={} engine={} step={step} elapsed_ms={}",
            self.source_id.0,
            self.launch,
            self.engine.as_str(),
            self.started.elapsed().as_millis()
        );
    }

    pub fn step_failed(&self, step: &'static str, error: &CoreError) {
        log::warn!("code=connection source={} launch={} engine={} step={step} reason={} status={} elapsed_ms={}",
            self.source_id.0, self.launch, self.engine.as_str(), error.code.as_str(),
            crate::logging::http_status(error), self.started.elapsed().as_millis());
    }

    pub fn engine(&self) -> Engine {
        self.engine
    }

    fn signal(&self, signal: SourceSignal) {
        #[cfg(feature = "diagnostics")]
        if let (SourceSignal::Payload(_), Some(measurements)) = (&signal, &self.measurements) {
            measurements.enqueued(self.source_id.0);
        }
        let _ = self.ingest_tx.send(Ingest {
            source_id: self.source_id,
            engine: self.engine,
            launch: self.launch,
            signal,
            #[cfg(feature = "diagnostics")]
            queued_at: std::time::Instant::now(),
        });
    }
}

/// One running source. Created by `Adapter::start`.
pub trait Source: Send + Sync {
    fn id(&self) -> SourceId;
    fn adapter_id(&self) -> &str;
    fn mode(&self) -> SourceMode;
    /// The engine the source runs on now, which can change after a switch.
    fn engine(&self) -> Engine;
    fn send(
        &self,
        text: &str,
        flags: SendFlags,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>>;
    /// End the source: its connections, retries and sends.
    fn stop(&self);
    /// The account this source posts with, once its sign-in names it. The hub
    /// uses it to tell the copy of an own reply from a viewer who typed the
    /// same words.
    fn posting_account(&self) -> Option<PostingAccount> {
        None
    }

    /// Current write permissions. The core intersects these with the engine declaration.
    fn stream_edit_fields(&self) -> Vec<StreamEditField> {
        Vec::new()
    }

    /// Minimum interval between completed refreshes. `None` means push only.
    fn stream_poll_interval(&self) -> Option<Duration> {
        None
    }

    /// Read current stream state. The adapter owns rate limits and retry constraints.
    fn refresh_stream(&self) -> StreamOperation<StreamFields> {
        Box::pin(async { Err(CoreError::new(CoreErrorCode::NotImplemented)) })
    }

    /// Recheck write permissions before the request. Report confirmed state through
    /// `SourceSink::stream_state` before resolving success.
    fn edit_stream(&self, _edit: StreamEdit) -> StreamOperation<()> {
        Box::pin(async { Err(CoreError::new(CoreErrorCode::StreamEditRefused)) })
    }
}

/// The account a source posts with, as the platform names it
/// (`setAccount`, `app/shared/captions/background.js:1224-1235`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostingAccount {
    /// The platform user id, trimmed; empty when unknown.
    pub userid: String,
    /// The login, trimmed, lower case, without a leading `@`; empty when unknown.
    pub username: String,
}

impl PostingAccount {
    pub fn new(userid: &str, username: &str) -> Self {
        Self {
            userid: userid.trim().chars().take(128).collect(),
            username: username
                .trim()
                .to_lowercase()
                .trim_start_matches('@')
                .chars()
                .take(128)
                .collect(),
        }
    }

    /// True when the message names a sender and that sender is another
    /// account: the user id when both have one, else the login
    /// (`whoSent` returns "other", `app/shared/captions/background.js:1241-1250`).
    pub fn names_other_sender(&self, message: &Value) -> bool {
        let field = |key: &str| match message.get(key) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        let userid = field("userid");
        if !self.userid.is_empty() && !userid.is_empty() {
            return userid.trim() != self.userid;
        }
        let username = field("username");
        if !self.username.is_empty() && !username.is_empty() {
            return username.trim().to_lowercase().trim_start_matches('@') != self.username;
        }
        false
    }
}

type PageStreamRefresh = mpsc::UnboundedSender<oneshot::Sender<Result<StreamFields, CoreError>>>;

/// A concrete source handle that wraps a running capture.
#[derive(Debug, Clone)]
pub struct SourceHandle {
    /// True once the core stopped the source.
    stopped: Arc<watch::Sender<bool>>,
    source_id: SourceId,
    adapter_id: String,
    mode: SourceMode,
    engine: Engine,
    /// Channel to send messages to the adapter for posting.
    send_tx: SendChannel,
    page_stream_refresh: Option<PageStreamRefresh>,
    account: Arc<std::sync::Mutex<Option<PostingAccount>>>,
}

impl SourceHandle {
    pub fn new(
        source_id: SourceId,
        adapter_id: String,
        mode: SourceMode,
        engine: Engine,
        send_tx: SendChannel,
    ) -> Self {
        Self {
            stopped: Arc::new(watch::Sender::new(false)),
            source_id,
            adapter_id,
            mode,
            engine,
            send_tx,
            page_stream_refresh: None,
            account: Arc::default(),
        }
    }

    pub(crate) fn set_page_stream_refresh(&mut self, refresh: PageStreamRefresh) {
        self.page_stream_refresh = Some(refresh);
    }

    /// Set or clear the posting account after the source's sign-in. Clones
    /// of this handle share it.
    pub fn set_posting_account(&self, account: Option<PostingAccount>) {
        if let Ok(mut slot) = self.account.lock() {
            *slot = account;
        }
    }

    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    pub fn adapter_id(&self) -> &str {
        &self.adapter_id
    }

    pub fn mode(&self) -> SourceMode {
        self.mode
    }

    /// Ends when the core stops the source. The source's tasks wait on it
    /// beside their work and end with it.
    pub fn stopped(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut stopped = self.stopped.subscribe();
        async move {
            let _ = stopped.wait_for(|stopped| *stopped).await;
        }
    }
}

impl Source for SourceHandle {
    fn id(&self) -> SourceId {
        self.source_id
    }

    fn adapter_id(&self) -> &str {
        &self.adapter_id
    }

    fn mode(&self) -> SourceMode {
        self.mode
    }

    fn engine(&self) -> Engine {
        self.engine
    }

    fn send(
        &self,
        text: &str,
        flags: SendFlags,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>> {
        let send_tx = self.send_tx.clone();
        let stopped = self.stopped.subscribe();
        let text = text.to_string();
        Box::pin(async move {
            if *stopped.borrow() {
                return Err(CoreError::new(CoreErrorCode::NotRunning));
            }
            let (reply_tx, reply_rx) = oneshot::channel();
            send_tx
                .send((text, flags, reply_tx))
                .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?;
            reply_rx.await.unwrap_or_else(|_| {
                let code = if *stopped.borrow() {
                    CoreErrorCode::NotRunning
                } else {
                    CoreErrorCode::Internal
                };
                Err(CoreError::new(code))
            })
        })
    }

    fn stop(&self) {
        self.stopped.send_replace(true);
    }

    fn stream_poll_interval(&self) -> Option<Duration> {
        self.page_stream_refresh
            .as_ref()
            .map(|_| Duration::from_secs(30))
    }

    fn refresh_stream(&self) -> StreamOperation<StreamFields> {
        let refresh = self.page_stream_refresh.clone();
        Box::pin(async move {
            let refresh = refresh.ok_or_else(|| CoreError::new(CoreErrorCode::NotImplemented))?;
            let (reply, result) = oneshot::channel();
            refresh
                .send(reply)
                .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?;
            result
                .await
                .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?
        })
    }

    fn posting_account(&self) -> Option<PostingAccount> {
        self.account.lock().ok().and_then(|slot| slot.clone())
    }
}

/// The site-protocol engine contract: a platform's module that speaks the
/// website's own chat protocol with the Website session
/// (`docs/PLATFORMS.md`, Website transport, Engines). It connects with the
/// session, delivers what it receives through the sink, reports its state
/// there, and sends through the returned [`Source`]. Its network parts are
/// the transport kit.
pub trait SiteProtocolModule: Send + Sync {
    /// Protocol id, for logs.
    fn id(&self) -> &str;

    /// Start the engine for one source with the stored session. The source
    /// reports [`Engine::SiteProtocol`].
    fn start(
        &self,
        input: SourceInput,
        session: crate::credentials::WebsiteSession,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError>;
}

/// One platform, reached through the contract in `docs/PLATFORMS.md`.
///
/// An adapter implements a method only for a capability it declares. Errors
/// are codes; the interface maps them to text.
pub trait Adapter: Send + Sync {
    /// The adapter id, equal to the saved source `target`.
    fn id(&self) -> &str;

    fn support(&self) -> Support;

    /// Payload `type` values this adapter owns.
    fn types(&self) -> &[&str];

    fn input_kind(&self) -> InputKind;

    /// Read the saved source field. A refused value returns a code.
    fn parse_input(&self, value: &str) -> Result<SourceInput, CoreError>;

    /// Modes the adapter can run in.
    fn modes(&self) -> &[SourceMode];

    /// The engines of one mode, in order of preference. The source start tries
    /// them in this order and the first entry is the preferred engine.
    fn engines(&self, mode: SourceMode) -> &[Engine] {
        match mode {
            SourceMode::Api => &[Engine::Api],
            SourceMode::Website => &[Engine::Page],
        }
    }

    /// Capabilities for a specific mode: the preferred engine's declaration.
    fn capabilities(&self, mode: SourceMode) -> Capabilities;

    /// Capabilities for a specific engine of a mode. An engine that declares
    /// nothing different reads the mode's declaration.
    fn engine_capabilities(&self, mode: SourceMode, _engine: Engine) -> Capabilities {
        self.capabilities(mode)
    }

    /// Website platform data for the page engine, when the adapter runs one.
    fn website(&self) -> Option<WebsiteData> {
        None
    }

    /// Sign-in data per mode, when the adapter offers sign-in.
    fn signin(&self) -> SigninData {
        SigninData::default()
    }

    /// Platform apps fields for an adapter that declares API sign-in.
    fn api_client_fields(&self) -> &[ApiClientField] {
        &[ApiClientField::ClientId]
    }

    /// Boolean setting keys that Setup can expose for this adapter.
    fn setup_choices(&self) -> &[&str] {
        &[]
    }

    /// True when a source of the mode reads the channel of the signed-in
    /// account, whatever its field says. The adapter then has at most one
    /// saved source of the mode, so no chat is read twice.
    fn channel_from_signin(&self, _mode: SourceMode) -> bool {
        false
    }

    /// The adapter's site-protocol module, when it has one.
    fn site_protocol(&self) -> Option<Arc<dyn SiteProtocolModule>> {
        None
    }

    /// Start capturing one source on the chosen engine of the mode.
    /// Payloads reach the hub through `sink`. An engine the adapter does not
    /// declare returns `engine_not_declared`.
    fn start(
        &self,
        mode: SourceMode,
        engine: Engine,
        input: SourceInput,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError>;
}

/// Build the code an adapter returns for a source field it refuses.
pub fn not_a_channel() -> CoreError {
    CoreError::new(CoreErrorCode::InputNotAChannel)
}

/// Build the code for an engine a mode does not offer.
pub fn engine_not_declared(engine: Engine) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::EngineNotDeclared,
        serde_json::json!({ "engine": engine.as_str() }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestAdapter;

    #[test]
    fn engine_order_is_data_and_differs_by_mode() {
        let adapter = TestAdapter::default();
        assert_eq!(adapter.engines(SourceMode::Api), &[Engine::Api]);
        assert_eq!(
            adapter.engines(SourceMode::Website),
            &[Engine::SiteProtocol, Engine::Page]
        );
        assert_eq!(
            adapter.engines(SourceMode::Website)[0],
            Engine::SiteProtocol
        );
    }

    #[test]
    fn capabilities_differ_by_engine_in_one_mode() {
        let adapter = TestAdapter::default();
        let site = adapter.engine_capabilities(SourceMode::Website, Engine::SiteProtocol);
        let page = adapter.engine_capabilities(SourceMode::Website, Engine::Page);
        assert!(site.capture.chat);
        assert!(page.capture.chat);
        assert_eq!(site.capture.user_id, vec![SourceMode::Website]);
        assert!(page.capture.user_id.is_empty());
        assert_eq!(site.max_length(), page.max_length());
    }

    #[test]
    fn website_data_and_signin_data_are_declared_as_data() {
        let adapter = TestAdapter::default();
        let website = adapter.website().expect("test adapter runs a page engine");
        assert!(website.chat.address.contains("{channel}"));
        assert!(!website.insert.input_selector.is_empty());
        assert!(matches!(website.insert.submit, Submit::Key(_)));

        let signin = adapter.signin();
        assert!(signin.website.is_some());
        assert!(signin.api.is_some());
        assert!(!signin.api.unwrap().scopes.is_empty());
    }

    #[test]
    fn site_protocol_module_registers_itself() {
        let adapter = TestAdapter::default();
        let module = adapter
            .site_protocol()
            .expect("test adapter has a site-protocol module");
        assert_eq!(module.id(), "test-protocol");
    }

    #[tokio::test]
    async fn site_protocol_engine_starts_through_the_module() {
        let adapter = TestAdapter::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(71), Engine::SiteProtocol, 1, tx);
        let source = adapter
            .start(
                SourceMode::Website,
                Engine::SiteProtocol,
                SourceInput::Username("test".into()),
                sink,
            )
            .unwrap();
        assert_eq!(source.engine(), Engine::SiteProtocol);
        assert_eq!(source.mode(), SourceMode::Website);
        assert_eq!(source.id(), SourceId(71));
    }

    #[tokio::test]
    async fn an_engine_the_mode_does_not_offer_is_refused_with_a_code() {
        let adapter = TestAdapter::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(71), Engine::Page, 1, tx);
        let error = adapter
            .start(
                SourceMode::Api,
                Engine::Page,
                SourceInput::Username("test".into()),
                sink,
            )
            .err()
            .expect("an engine the mode does not offer is refused");
        assert_eq!(error.code, CoreErrorCode::EngineNotDeclared);
        assert_eq!(error.data["engine"], serde_json::json!("page"));
    }

    #[tokio::test]
    async fn stop_ends_the_wait_of_every_clone() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let handle =
            SourceHandle::new(SourceId(1), "test".into(), SourceMode::Api, Engine::Api, tx);
        let waiting = tokio::spawn(handle.clone().stopped());
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        handle.stop();
        tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .expect("stop ends the wait")
            .unwrap();
        // A wait that starts after the stop ends at once.
        tokio::time::timeout(std::time::Duration::from_secs(1), handle.stopped())
            .await
            .expect("an earlier stop counts");
    }

    #[test]
    fn source_input_keeps_its_kind_and_value() {
        let input = SourceInput::Username("test_channel".into());
        assert_eq!(input.value(), "test_channel");
        let json = serde_json::to_value(&input).unwrap();
        assert_eq!(json, serde_json::json!({ "username": "test_channel" }));
        let back: SourceInput = serde_json::from_value(json).unwrap();
        assert_eq!(back, input);
    }

    #[test]
    fn unit_enum_names_are_snake_case_and_round_trip() {
        use crate::names::check_names;
        check_names(Engine::ALL, Engine::as_str);
        check_names(SourceMode::ALL, SourceMode::as_str);
        check_names(InputKind::ALL, InputKind::as_str);
        check_names(Support::ALL, Support::as_str);
        check_names(AccountRole::ALL, AccountRole::as_str);
    }

    #[test]
    fn adapter_declarations_hold_no_upstream_host() {
        let adapter = TestAdapter::default();
        let mut values = vec![];
        if let Some(website) = adapter.website() {
            values.push(website.chat.address);
        }
        if let Some(signin) = adapter.signin().website {
            values.push(signin.signin_address);
            values.extend(signin.account_check.map(|check| check.address));
        }
        if let Some(signin) = adapter.signin().api {
            values.push(signin.authorize_address);
            values.extend(signin.token_address);
        }
        for value in values {
            assert!(
                !crate::guard::is_upstream_host(value),
                "upstream host in adapter data: {value}"
            );
        }
    }
}
