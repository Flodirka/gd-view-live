//! gdv-fixture-host: the core with test control, the Twitch adapter and a
//! local Twitch stand-in in one test process, for the raw-frame fixtures in
//! `contract/fixtures-twitch`. It is never shipped: the production core links
//! no adapter. The fixture runner starts it as it starts `gdv-core` (same
//! environment, same test-control port). Its extension methods, reached by
//! the fixture step `platform`, start a Twitch source on the stand-in, feed
//! the stand-in raw IRC and EventSub frames, and report the Helix sends.

use gdv_adapter_twitch::standin::{Answers, Standin};
use gdv_adapter_twitch::Twitch;
use gdv_core::adapter::{AccountRole, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::handle::CoreEvent;
use gdv_core::runtime::start_with_control;
use gdv_core::test_control::{ControlCall, ControlExtension};
use gdv_core::{
    settings, CoreConfig, CoreError, CoreErrorCode, CoreHandle, Kit, SourceId, SourceState,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

const ADAPTER: &str = "twitch";
/// The channel every fixture source reads.
const CHANNEL: &str = "test_channel";
const WAIT: Duration = Duration::from_secs(5);

struct Host {
    standin: Standin,
    kit: Kit,
    /// The one saved Twitch source; every fixture restarts it, so its id
    /// (the `tid` a reply names) stays the same for the run.
    source: Mutex<Option<SourceId>>,
}

fn bad_params(what: &str) -> CoreError {
    CoreError::with_data(CoreErrorCode::ProtocolError, json!({ "params": what }))
}

/// The stand-in data a fixture gives: `tokens` (token to its validation
/// answer), `users` (login to its Helix user), `badges`, `subscribe_status`.
fn answers(value: &Value) -> Answers {
    let map = |key: &str| -> HashMap<String, Value> {
        value[key]
            .as_object()
            .map(|object| object.clone().into_iter().collect())
            .unwrap_or_default()
    };
    Answers {
        tokens: map("tokens"),
        users: map("users"),
        badges: value.get("badges").cloned().unwrap_or_else(|| json!({})),
        subscribe_status: value["subscribe_status"]
            .as_u64()
            .and_then(|status| u16::try_from(status).ok())
            .unwrap_or(202),
        ..Answers::default()
    }
}

impl Host {
    /// Start the fixture's Twitch source: stand-in data, the stored main
    /// token (none reads as a guest), then the saved source started again
    /// and connected. A signed-in source also waits for its EventSub
    /// subscriptions.
    async fn source(&self, params: Value, handle: CoreHandle) -> Result<Value, CoreError> {
        let saved = *self.source.lock().unwrap();
        if let Some(saved) = saved {
            handle.source_stop(saved).await?;
        }
        self.standin.set_answers(answers(&params["answers"]));
        self.standin.clear_requests();
        let token = params["token"].as_str();
        match token {
            Some(token) => self.kit.credentials.set_api_token(
                ADAPTER,
                AccountRole::Main,
                &ApiToken {
                    access_token: token.into(),
                    ..ApiToken::default()
                },
            )?,
            None => {
                self.kit
                    .credentials
                    .sign_out(ADAPTER, SourceMode::Api, AccountRole::Main)?;
            }
        }
        let mut events = handle.subscribe();
        let id = match saved {
            Some(id) => id,
            None => {
                let id = handle
                    .source_add(
                        ADAPTER,
                        SourceMode::Api,
                        SourceInput::Username(CHANNEL.into()),
                    )
                    .await?;
                *self.source.lock().unwrap() = Some(id);
                id
            }
        };
        handle.source_restart(id).await?;
        tokio::time::timeout(WAIT, async {
            loop {
                match events.recv().await {
                    Ok(CoreEvent::SourceState { info })
                        if info.id == id && info.state == SourceState::Connected =>
                    {
                        return Ok(())
                    }
                    Ok(CoreEvent::SourceState { info }) if info.id == id => {
                        if let SourceState::Error { code } = info.state {
                            return Err(CoreError::new(code));
                        }
                    }
                    Err(RecvError::Closed) => {
                        return Err(CoreError::new(CoreErrorCode::NotRunning))
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| CoreError::new(CoreErrorCode::ConnectFailed))??;
        if token.is_some() {
            self.subscriptions_settled().await;
        }
        Ok(json!({ "source": id.0 }))
    }

    /// Wait until no new EventSub subscription came for 300 ms.
    async fn subscriptions_settled(&self) {
        let count = || {
            self.standin
                .requests()
                .iter()
                .filter(|r| r.path.starts_with("/helix/eventsub/subscriptions"))
                .count()
        };
        let _ = tokio::time::timeout(WAIT, async {
            let mut last = usize::MAX;
            loop {
                let now = count();
                if now == last && now > 0 {
                    return;
                }
                last = now;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        })
        .await;
    }

    /// Hand the stand-in raw frames: `chat` IRC lines, then `events` EventSub
    /// frames.
    fn frames(&self, params: &Value) -> Result<Value, CoreError> {
        for line in params["chat"].as_array().into_iter().flatten() {
            self.standin
                .say(line.as_str().ok_or_else(|| bad_params("chat"))?);
        }
        for frame in params["events"].as_array().into_iter().flatten() {
            let _ = self.standin.events_say.send(frame.to_string());
        }
        Ok(json!({ "state": true }))
    }

    /// The bodies of the Helix chat sends so far, oldest first.
    fn sends(&self) -> Value {
        self.standin
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/helix/chat/messages")
            .map(|r| r.body)
            .collect()
    }
}

struct Extension(Arc<Host>);

impl ControlExtension for Extension {
    fn call(&self, method: &str, params: Value, handle: CoreHandle) -> Option<ControlCall> {
        let host = Arc::clone(&self.0);
        Some(match method {
            "twitch_source" => Box::pin(async move { host.source(params, handle).await }),
            "twitch_frames" => Box::pin(async move { host.frames(&params) }),
            "twitch_sends" => Box::pin(async move { Ok(host.sends()) }),
            _ => return None,
        })
    }
}

fn main() {
    let config = CoreConfig::from_env();
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    if let Err(error) = gdv_core::logging::init(&profile) {
        eprintln!("log init failed: {error}");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let standin = runtime.block_on(Standin::start(Answers::default()));
    let kit = Kit::open(&profile);
    let adapter = Arc::new(Twitch::with_endpoints(
        kit.clone(),
        standin.endpoints.clone(),
    ));
    let host = Arc::new(Host {
        standin,
        kit: kit.clone(),
        source: Mutex::new(None),
    });
    let core = match start_with_control(config, kit, vec![adapter], Arc::new(Extension(host))) {
        Ok(core) => core,
        Err(error) => {
            eprintln!("core start failed: {error}");
            std::process::exit(1);
        }
    };
    let mut events = core.subscribe();
    runtime.block_on(async {
        loop {
            match events.recv().await {
                Ok(CoreEvent::Shutdown) | Err(RecvError::Closed) => break,
                _ => {}
            }
        }
    });
}
