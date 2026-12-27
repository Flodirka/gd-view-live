//! Test implementations of the core contracts (T161).
//!
//! Each contract has one test implementation that registers itself exactly as
//! a real module will: the test adapter here, its page data, its sign-in data
//! and its site-protocol module. Unit tests and the fixture runner
//! (`test-control`) drive the same code, so a place is proven before a real
//! platform uses it.
//!
//! Compiled for unit tests and with `--features test-control`. No release
//! build contains it.

pub mod obs;

use crate::adapter::{
    engine_not_declared, AccountCheck, Adapter, ApiClientField, ApiSignin, Capabilities,
    CaptureCapabilities, Engine, InputKind, InsertInto, Loopback, OAuthGrant, SendCapabilities,
    SendFlags, SigninCapabilities, SigninData, SiteProtocolModule, Source, SourceHandle,
    SourceInput, SourceMode, SourceSink, Submit, Support, WebsiteChat, WebsiteData, WebsiteSignin,
};
use crate::credentials::{WebsiteSession, WebsiteSigninFlow};
use crate::error::{CoreError, CoreErrorCode};
use crate::transport::page::{PageEvent, PageFuture, PageHost, PageId, PageSpec};
use crate::{
    SourceId, StreamCapabilities, StreamEdit, StreamEditField, StreamField, StreamFields,
    StreamOperation,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// One source started by the test adapter: a send log entry per send.
type SendLog = Arc<Mutex<Vec<Value>>>;

/// The adapter that unit tests and fixture runs drive. It owns the payload
/// types that fixtures capture, declares both modes and both Website engines,
/// sends in every mode and logs each send.
pub struct TestAdapter {
    types: Vec<&'static str>,
    modes: Vec<SourceMode>,
    sinks: Arc<Mutex<Vec<SourceSink>>>,
    sends: SendLog,
    /// Engines whose start fails, as a refused connect does.
    refused: Arc<Mutex<HashSet<Engine>>>,
    /// The Website session the site-protocol engine starts with.
    session: Arc<Mutex<Option<WebsiteSession>>>,
    stream: Option<StreamProbe>,
    /// API sources read the channel of the signed-in account.
    signin_channel: bool,
    client_fields: Option<&'static [ApiClientField]>,
    #[cfg(test)]
    page_read_only: bool,
}

impl Default for TestAdapter {
    fn default() -> Self {
        Self {
            types: vec!["test", "twitch", "youtube", "youtubeshorts"],
            modes: vec![SourceMode::Api, SourceMode::Website],
            sinks: Arc::new(Mutex::new(Vec::new())),
            sends: Arc::new(Mutex::new(Vec::new())),
            refused: Arc::default(),
            session: Arc::new(Mutex::new(Some(WebsiteSession::default()))),
            stream: None,
            signin_channel: false,
            client_fields: Some(&[ApiClientField::ClientId]),
            #[cfg(test)]
            page_read_only: false,
        }
    }
}

impl TestAdapter {
    #[cfg(any(test, feature = "test-control"))]
    pub(crate) fn with_stream(stream: StreamProbe) -> Self {
        Self {
            stream: Some(stream),
            ..Self::default()
        }
    }

    #[cfg(any(test, feature = "test-control"))]
    pub(crate) fn report_stream(
        &self,
        id: SourceId,
        fields: StreamFields,
    ) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .iter()
            .rev()
            .find(|sink| sink.source_id() == id)
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.stream_state(fields);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn with_signin_channel() -> Self {
        Self {
            signin_channel: true,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn with_client_fields(client_fields: Option<&'static [ApiClientField]>) -> Self {
        Self {
            client_fields,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn with_read_only_page() -> Self {
        Self {
            page_read_only: true,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn stream_sink(&self, start: usize) -> SourceSink {
        self.sinks.lock().unwrap()[start].clone()
    }

    /// Push a capture through the newest sink, as a platform would.
    pub fn capture(&self, payload: Value) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .last()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.push(payload);
        Ok(())
    }

    /// Report a platform delete through the newest sink, as a platform
    /// would after a moderator action.
    pub fn delete(&self, data: Value) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .last()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.delete(data);
        Ok(())
    }

    /// Push a capture through the newest sink of one engine: the engine
    /// delivers it, even after the source left that engine.
    pub fn capture_on(&self, engine: Engine, payload: Value) -> Result<(), CoreError> {
        self.with_sink(engine, |sink| sink.push(payload))
    }

    /// Push a capture through the sink of one start, oldest first: a
    /// stopped start that still delivers.
    pub fn capture_from_start(&self, start: usize, payload: Value) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .get(start)
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.push(payload);
        Ok(())
    }

    /// Make the engine report a lost connection that it reconnects by itself.
    pub fn lose(&self, engine: Engine, code: CoreErrorCode) -> Result<(), CoreError> {
        self.with_sink(engine, |sink| sink.lost(CoreError::new(code)))
    }

    /// Make the newest sink of the engine report that it reached the chat.
    pub fn reconnect(&self, engine: Engine) -> Result<(), CoreError> {
        self.with_sink(engine, |sink| sink.connected())
    }

    /// Make the running engine report a failure with a code, as a lost
    /// connection does.
    pub fn fail(&self, engine: Engine, code: CoreErrorCode) -> Result<(), CoreError> {
        self.with_sink(engine, |sink| sink.failed(CoreError::new(code)))
    }

    /// Set or clear the Website session; without one the site-protocol
    /// engine answers `session_missing`.
    pub fn set_session(&self, session: Option<WebsiteSession>) {
        *self.session.lock().expect("session lock poisoned") = session;
    }

    /// Make every later start of an engine fail with `connect_failed`.
    pub fn refuse(&self, engine: Engine) {
        self.refused
            .lock()
            .expect("refused lock poisoned")
            .insert(engine);
    }

    fn with_sink(&self, engine: Engine, run: impl FnOnce(&SourceSink)) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .iter()
            .rev()
            .find(|sink| sink.engine() == engine)
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        run(sink);
        Ok(())
    }

    /// Sends so far, as `{ "data": { tid, response, bot } }`. Waits briefly
    /// for a send that the hub has routed but the source has not run yet.
    pub async fn take_sends(&self) -> Vec<Value> {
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
        self.take_sends_now()
    }

    /// Sends so far, without waiting.
    pub fn take_sends_now(&self) -> Vec<Value> {
        std::mem::take(&mut *self.sends.lock().expect("send log lock poisoned"))
    }

    /// Drop the send log between fixture steps.
    pub fn clear_sends(&self) {
        self.sends.lock().expect("send log lock poisoned").clear();
    }

    fn send_log(&self) -> SendLog {
        Arc::clone(&self.sends)
    }
}

/// Start one test source on one engine. It reports `connected` at once. The
/// sink is kept so `capture` can push through it.
fn start_test_source(
    mode: SourceMode,
    engine: Engine,
    sinks: &Arc<Mutex<Vec<SourceSink>>>,
    sends: &SendLog,
    sink: SourceSink,
) -> SourceHandle {
    let id = sink.source_id();
    sink.connected();
    let (send_tx, mut send_rx) =
        mpsc::unbounded_channel::<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>();
    let sends = Arc::clone(sends);
    tokio::spawn(async move {
        while let Some((text, flags, reply)) = send_rx.recv().await {
            let mut data = json!({ "tid": id.0, "response": text, "bot": flags.bot });
            if let Some(parent) = flags.reply_parent {
                data["reply_parent"] = json!(parent);
            }
            sends
                .lock()
                .expect("send log lock poisoned")
                .push(json!({"data":data}));
            let _ = reply.send(Ok(()));
        }
    });
    sinks.lock().expect("sink lock poisoned").push(sink);
    SourceHandle::new(id, "test".into(), mode, engine, send_tx)
}

/// The test adapter's site-protocol module. It registers through
/// `Adapter::site_protocol` and starts a source the same way a real protocol
/// module will.
pub struct TestSiteProtocol {
    sinks: Arc<Mutex<Vec<SourceSink>>>,
    sends: SendLog,
}

impl SiteProtocolModule for TestSiteProtocol {
    fn id(&self) -> &str {
        "test-protocol"
    }

    fn start(
        &self,
        _input: SourceInput,
        _session: WebsiteSession,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError> {
        Ok(Box::new(start_test_source(
            SourceMode::Website,
            Engine::SiteProtocol,
            &self.sinks,
            &self.sends,
            sink,
        )))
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
        if value.trim().is_empty() {
            return Err(crate::adapter::not_a_channel());
        }
        Ok(SourceInput::Username(value.to_string()))
    }

    fn modes(&self) -> &[SourceMode] {
        &self.modes
    }

    fn channel_from_signin(&self, mode: SourceMode) -> bool {
        self.signin_channel && mode == SourceMode::Api
    }

    fn engines(&self, mode: SourceMode) -> &[Engine] {
        match mode {
            SourceMode::Api => &[Engine::Api],
            SourceMode::Website => &[Engine::SiteProtocol, Engine::Page],
        }
    }

    fn capabilities(&self, mode: SourceMode) -> Capabilities {
        Capabilities {
            capture: CaptureCapabilities {
                chat: true,
                events: vec![],
                user_id: match mode {
                    SourceMode::Api => vec![SourceMode::Api],
                    SourceMode::Website => vec![],
                },
            },
            send: Some(SendCapabilities {
                max_length: Some(500),
                split: None,
            }),
            signin: SigninCapabilities {
                website: mode == SourceMode::Website,
                api: mode == SourceMode::Api,
            },
            stream: self
                .stream
                .as_ref()
                .filter(|_| mode == SourceMode::Api)
                .map(|_| StreamCapabilities {
                    read: vec![
                        StreamField::Live,
                        StreamField::Title,
                        StreamField::Category,
                        StreamField::Tags,
                        StreamField::Viewers,
                        StreamField::StartedAt,
                    ],
                    edit: vec![StreamEditField::Title],
                    labels: vec![],
                    thumbnail_max_bytes: None,
                }),
        }
    }

    /// The site-protocol engine carries a stable `userid` for the website; the
    /// page engine does not. The fixture checks prove the per-engine check.
    fn engine_capabilities(&self, mode: SourceMode, engine: Engine) -> Capabilities {
        let mut declared = self.capabilities(mode);
        if mode == SourceMode::Website && engine == Engine::SiteProtocol {
            declared.capture.user_id = vec![SourceMode::Website];
        }
        #[cfg(test)]
        if self.page_read_only && engine == Engine::Page {
            declared.send = None;
        }
        declared
    }

    fn website(&self) -> Option<WebsiteData> {
        Some(WebsiteData {
            retry_chat: false,
            chat: WebsiteChat {
                address: "https://chat.test.invalid/{channel}",
                capture_script: "capture-test.js",
            },
            stream_script: None,
            stream_read: &[],
            insert: InsertInto {
                input_selector: "#chat-input",
                submit: Submit::Key("Enter"),
            },
        })
    }

    fn api_client_fields(&self) -> &[ApiClientField] {
        self.client_fields.unwrap_or_default()
    }

    fn signin(&self) -> SigninData {
        SigninData {
            website: Some(WebsiteSignin {
                signin_address: "https://chat.test.invalid/signin",
                cookie_domain: "test.invalid",
                session_cookie: "session",
                account_check: Some(AccountCheck {
                    address: "https://chat.test.invalid/api/me",
                    auth_cookie: "session",
                    auth_scheme: "Test",
                    id: "/id",
                    name: "/login",
                }),
            }),
            api: self.client_fields.map(|_| ApiSignin {
                grant: OAuthGrant::CodePkce,
                loopback: Loopback {
                    host: "127.0.0.1",
                    port: 0,
                    path: "/auth/test",
                },
                authorize_address: "https://auth.test.invalid/authorize",
                token_address: Some("https://auth.test.invalid/token"),
                scopes: &["chat:read", "chat:write"],
                authorize_params: &[],
            }),
            api_bot: self.client_fields.map(|_| ApiSignin {
                grant: OAuthGrant::CodePkce,
                loopback: Loopback {
                    host: "127.0.0.1",
                    port: 0,
                    path: "/auth/test",
                },
                authorize_address: "https://auth.test.invalid/authorize",
                token_address: Some("https://auth.test.invalid/token"),
                scopes: &["chat:write"],
                authorize_params: &[],
            }),
        }
    }

    fn site_protocol(&self) -> Option<Arc<dyn SiteProtocolModule>> {
        Some(Arc::new(TestSiteProtocol {
            sinks: Arc::clone(&self.sinks),
            sends: self.send_log(),
        }))
    }

    fn start(
        &self,
        mode: SourceMode,
        engine: Engine,
        input: SourceInput,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError> {
        if !self.engines(mode).contains(&engine) {
            return Err(engine_not_declared(engine));
        }
        if self
            .refused
            .lock()
            .expect("refused lock poisoned")
            .contains(&engine)
        {
            return Err(CoreError::new(CoreErrorCode::ConnectFailed));
        }
        if engine == Engine::SiteProtocol {
            let module = self
                .site_protocol()
                .ok_or_else(|| engine_not_declared(engine))?;
            let session = self
                .session
                .lock()
                .expect("session lock poisoned")
                .clone()
                .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
            return module.start(input, session, sink);
        }
        let source = start_test_source(mode, engine, &self.sinks, &self.sends, sink.clone());
        if let Some(probe) = self.stream.as_ref().filter(|_| mode == SourceMode::Api) {
            return Ok(Box::new(TestStreamSource {
                source,
                sink,
                probe: probe.clone(),
                polls: input == SourceInput::Username("polling".into()),
            }));
        }
        Ok(Box::new(source))
    }
}

#[derive(Clone, Default)]
pub(crate) struct StreamProbe {
    pub authorized: Arc<AtomicBool>,
    pub allow_write: Arc<AtomicBool>,
    pub polls: Arc<AtomicUsize>,
    pub writes: Arc<AtomicUsize>,
    pub fail_refresh: Arc<AtomicBool>,
}

struct TestStreamSource {
    source: SourceHandle,
    sink: SourceSink,
    probe: StreamProbe,
    polls: bool,
}

impl Source for TestStreamSource {
    fn id(&self) -> SourceId {
        self.source.id()
    }
    fn adapter_id(&self) -> &str {
        self.source.adapter_id()
    }
    fn mode(&self) -> SourceMode {
        self.source.mode()
    }
    fn engine(&self) -> Engine {
        self.source.engine()
    }
    fn send(&self, text: &str, flags: SendFlags) -> StreamOperation<()> {
        self.source.send(text, flags)
    }
    fn stop(&self) {
        self.source.stop();
    }

    fn stream_edit_fields(&self) -> Vec<StreamEditField> {
        if self.probe.authorized.load(Ordering::Relaxed) {
            vec![StreamEditField::Title]
        } else {
            Vec::new()
        }
    }

    fn stream_poll_interval(&self) -> Option<Duration> {
        self.polls.then_some(Duration::from_millis(40))
    }

    fn refresh_stream(&self) -> StreamOperation<StreamFields> {
        let probe = self.probe.clone();
        Box::pin(async move {
            probe.polls.fetch_add(1, Ordering::Relaxed);
            if probe.fail_refresh.load(Ordering::Relaxed) {
                return Err(CoreError::new(CoreErrorCode::ConnectFailed));
            }
            Ok(StreamFields {
                live: Some(true),
                viewers: Some(7),
                ..StreamFields::default()
            })
        })
    }

    fn edit_stream(&self, edit: StreamEdit) -> StreamOperation<()> {
        let probe = self.probe.clone();
        let sink = self.sink.clone();
        Box::pin(async move {
            if !probe.authorized.load(Ordering::Relaxed)
                || !probe.allow_write.load(Ordering::Relaxed)
            {
                return Err(CoreError::new(CoreErrorCode::StreamEditRefused));
            }
            probe.writes.fetch_add(1, Ordering::Relaxed);
            sink.stream_state(StreamFields {
                title: edit.title.map(|title| title.trim().to_owned()),
                live: Some(true),
                viewers: Some(7),
                ..StreamFields::default()
            });
            Ok(())
        })
    }
}

/// One page of the test host.
struct TestPage {
    spec: PageSpec,
    events: mpsc::UnboundedSender<PageEvent>,
}

/// The test page host: keeps pages in memory, answers every DevTools command
/// with `{}`, and logs each call. It registers through `Kit::page_host` as a
/// real host will.
#[derive(Default)]
pub struct TestPageHost {
    pages: Arc<Mutex<Vec<(PageId, TestPage)>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl TestPageHost {
    /// The spec a page was opened with.
    pub fn spec(&self, page: PageId) -> Option<PageSpec> {
        let pages = self.pages.lock().expect("page lock poisoned");
        pages
            .iter()
            .find(|(id, _)| *id == page)
            .map(|(_, p)| p.spec.clone())
    }

    /// Send a message from the page's scripts, as the shim does.
    pub fn emit(&self, page: PageId, data: Value) {
        self.event(page, PageEvent::Message { page, data });
    }

    /// The operations called so far, in order.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("call log lock poisoned").clone()
    }

    fn event(&self, page: PageId, event: PageEvent) {
        let pages = self.pages.lock().expect("page lock poisoned");
        if let Some((_, p)) = pages.iter().find(|(id, _)| *id == page) {
            let _ = p.events.send(event);
        }
    }

    /// Log the call and answer `source_missing` for a page that is not open.
    fn call(&self, page: PageId, name: String) -> Result<(), CoreError> {
        self.calls
            .lock()
            .expect("call log lock poisoned")
            .push(name);
        let pages = self.pages.lock().expect("page lock poisoned");
        if pages.iter().any(|(id, _)| *id == page) {
            Ok(())
        } else {
            Err(CoreError::new(CoreErrorCode::SourceMissing))
        }
    }
}

impl PageHost for TestPageHost {
    fn open(&self, spec: PageSpec, events: mpsc::UnboundedSender<PageEvent>) -> PageFuture<PageId> {
        let mut pages = self.pages.lock().expect("page lock poisoned");
        let page = PageId(pages.len() as u64 + 1);
        let _ = events.send(PageEvent::Loaded { page });
        pages.push((page, TestPage { spec, events }));
        self.calls
            .lock()
            .expect("call log lock poisoned")
            .push("open".into());
        Box::pin(async move { Ok(page) })
    }

    fn inject(&self, page: PageId, script: String) -> PageFuture<()> {
        let result = self.call(page, "inject".into()).map(|()| {
            let mut pages = self.pages.lock().expect("page lock poisoned");
            if let Some((_, p)) = pages.iter_mut().find(|(id, _)| *id == page) {
                p.spec.document_start.push(script);
            }
        });
        Box::pin(async move { result })
    }

    fn devtools(&self, page: PageId, method: String, _params: Value) -> PageFuture<Value> {
        let result = self
            .call(page, format!("devtools {method}"))
            .map(|()| json!({}));
        Box::pin(async move { result })
    }

    fn close(&self, page: PageId) -> PageFuture<()> {
        let result = self.call(page, "close".into());
        self.pages
            .lock()
            .expect("page lock poisoned")
            .retain(|(id, _)| *id != page);
        Box::pin(async move { result })
    }

    fn trim_memory(&self, page: PageId) -> PageFuture<()> {
        let result = self.call(page, "trim_memory".into());
        Box::pin(async move { result })
    }

    fn restart(&self, page: PageId) -> PageFuture<()> {
        let result = self.call(page, "restart".into());
        if result.is_ok() {
            self.event(page, PageEvent::Loaded { page });
        }
        Box::pin(async move { result })
    }
}

/// The test Website sign-in flow: answers a session with one cookie of the
/// cookie domain, or waits forever when told to, so a cancel can be tested.
#[derive(Default)]
pub struct TestSigninFlow {
    pub wait_forever: bool,
}

impl WebsiteSigninFlow for TestSigninFlow {
    fn sign_out(
        &self,
        _signin: crate::adapter::WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }

    fn sign_in(
        &self,
        _adapter_id: &str,
        signin: crate::adapter::WebsiteSignin,
    ) -> Pin<Box<dyn Future<Output = Result<WebsiteSession, CoreError>> + Send>> {
        let wait_forever = self.wait_forever;
        Box::pin(async move {
            if wait_forever {
                std::future::pending::<()>().await;
            }
            Ok(WebsiteSession {
                account: Some(crate::credentials::AccountName {
                    id: "1".into(),
                    name: "viewer_one".into(),
                }),
                cookies: vec![crate::credentials::Cookie {
                    name: "session".into(),
                    value: "test-cookie".into(),
                    domain: signin.cookie_domain.into(),
                    path: "/".into(),
                    expires: None,
                    secure: true,
                    http_only: true,
                }],
            })
        })
    }
}

/// One HTTP/1.1 request that a local stand-in server read.
pub struct ReadRequest {
    pub method: String,
    /// The request target: the path with its query.
    pub target: String,
    /// Header names in lower case.
    pub headers: std::collections::HashMap<String, String>,
    pub body: Vec<u8>,
    /// The request as it came: head and body.
    pub raw: Vec<u8>,
}

impl ReadRequest {
    /// The target without its query.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }
}

/// Read one request: the head, then a body of `content-length` bytes, or
/// what came before the client closed. `None` when the connection ends
/// before the head does.
pub async fn read_http_request(
    socket: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Option<ReadRequest> {
    use tokio::io::AsyncReadExt;
    let mut raw = Vec::new();
    let mut buffer = [0u8; 8192];
    let head_end = loop {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_string();
    let target = first.next().unwrap_or_default().to_string();
    let headers: std::collections::HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    while raw.len() < head_end + length {
        match socket.read(&mut buffer).await {
            Ok(read) if read > 0 => raw.extend_from_slice(&buffer[..read]),
            _ => break,
        }
    }
    let body = raw[head_end..].to_vec();
    Some(ReadRequest {
        method,
        target,
        headers,
        body,
        raw,
    })
}
