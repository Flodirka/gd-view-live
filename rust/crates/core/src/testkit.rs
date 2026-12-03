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

use crate::adapter::{
    engine_not_declared, Adapter, ApiSignin, Capabilities, CaptureCapabilities, Engine, InputKind,
    InsertInto, SendCapabilities, SendFlags, SigninCapabilities, SigninData, SiteProtocolModule,
    Source, SourceHandle, SourceInput, SourceMode, SourceSink, Submit, Support, WebsiteChat,
    WebsiteData, WebsiteSignin,
};
use crate::error::{CoreError, CoreErrorCode};
use serde_json::{json, Value};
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
}

impl Default for TestAdapter {
    fn default() -> Self {
        Self {
            types: vec!["test", "twitch", "youtube", "youtubeshorts"],
            modes: vec![SourceMode::Api, SourceMode::Website],
            sinks: Arc::new(Mutex::new(Vec::new())),
            sends: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl TestAdapter {
    /// Push a capture through the first source's sink, as a platform would.
    pub fn capture(&self, payload: Value) -> Result<(), CoreError> {
        let sinks = self.sinks.lock().expect("sink lock poisoned");
        let sink = sinks
            .first()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        sink.push(payload);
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

/// Start one test source on one engine. The sink is kept so `capture` can push
/// through the first source.
fn start_test_source(
    mode: SourceMode,
    engine: Engine,
    sinks: &Arc<Mutex<Vec<SourceSink>>>,
    sends: &SendLog,
    sink: SourceSink,
) -> Result<Box<dyn Source>, CoreError> {
    let id = sink.source_id();
    let (send_tx, mut send_rx) =
        mpsc::unbounded_channel::<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>();
    let sends = Arc::clone(sends);
    tokio::spawn(async move {
        while let Some((text, flags, reply)) = send_rx.recv().await {
            sends.lock().expect("send log lock poisoned").push(json!({
                "data": { "tid": id.0, "response": text, "bot": flags.bot }
            }));
            let _ = reply.send(Ok(()));
        }
    });
    sinks.lock().expect("sink lock poisoned").push(sink);
    Ok(Box::new(SourceHandle::new(
        id,
        "test".into(),
        mode,
        engine,
        send_tx,
    )))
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

    fn start(&self, _input: SourceInput, sink: SourceSink) -> Result<Box<dyn Source>, CoreError> {
        start_test_source(
            SourceMode::Website,
            Engine::SiteProtocol,
            &self.sinks,
            &self.sends,
            sink,
        )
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
            }),
            signin: SigninCapabilities {
                website: mode == SourceMode::Website,
                api: mode == SourceMode::Api,
            },
        }
    }

    /// The site-protocol engine carries a stable `userid` for the website; the
    /// page engine does not. The fixture checks prove the per-engine check.
    fn engine_capabilities(&self, mode: SourceMode, engine: Engine) -> Capabilities {
        let mut declared = self.capabilities(mode);
        if mode == SourceMode::Website && engine == Engine::SiteProtocol {
            declared.capture.user_id = vec![SourceMode::Website];
        }
        declared
    }

    fn website(&self) -> Option<WebsiteData> {
        Some(WebsiteData {
            chat: WebsiteChat {
                address: "https://chat.test.invalid/{channel}",
                capture_script: "capture-test.js",
            },
            insert: InsertInto {
                input_selector: "#chat-input",
                submit: Submit::Key("Enter"),
            },
        })
    }

    fn signin(&self) -> SigninData {
        SigninData {
            website: Some(WebsiteSignin {
                signin_address: "https://chat.test.invalid/signin",
                cookie_domain: "test.invalid",
                account_check: "https://chat.test.invalid/api/me",
            }),
            api: Some(ApiSignin {
                authorize_address: "https://auth.test.invalid/authorize",
                token_address: "https://auth.test.invalid/token",
                scopes: &["chat:read", "chat:write"],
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
        if engine == Engine::SiteProtocol {
            let module = self
                .site_protocol()
                .ok_or_else(|| engine_not_declared(engine))?;
            return module.start(input, sink);
        }
        start_test_source(mode, engine, &self.sinks, &self.sends, sink)
    }
}
