//! gdv-fixture-host: the core with test control, the Twitch and YouTube
//! adapters and their local stand-ins in one test process, for the raw-frame
//! fixtures in `contract/fixtures-twitch` and `contract/fixtures-youtube`. It is never shipped: the production core links
//! no adapter. The fixture runner starts it as it starts `gdv-core` (same
//! environment, same test-control port). Its extension methods, reached by
//! the fixture step `platform`, start a source on a stand-in, feed the
//! stand-in raw frames (Twitch IRC and EventSub, YouTube chat answers),
//! drop the stand-in chat connection and report the sends. The end-to-end
//! bench in `tests/` (T195) starts it the same way.

use gdv_adapter_twitch::standin::{Answers, Standin};
use gdv_adapter_twitch::Twitch;
use gdv_adapter_youtube::standin::{Answer, Standin as YouTubeStandin};
use gdv_adapter_youtube::YouTube;
use gdv_core::adapter::{AccountRole, SourceMode};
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
const YOUTUBE: &str = gdv_adapter_youtube::ADAPTER_ID;
/// The channel every fixture source reads.
const CHANNEL: &str = "test_channel";
const WAIT: Duration = Duration::from_secs(5);

struct Host {
    standin: Standin,
    youtube: YouTubeStandin,
    kit: Kit,
    /// The one saved source of each adapter; every fixture restarts it, so
    /// its id (the `tid` a reply names) stays the same for the run.
    source: Mutex<Option<SourceId>>,
    /// The saved YouTube source of each input.
    youtube_sources: Mutex<HashMap<String, SourceId>>,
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

/// Start a saved source again and wait until it is connected.
async fn restart(handle: &CoreHandle, id: SourceId) -> Result<(), CoreError> {
    let events = handle.subscribe();
    handle.source_restart(id).await?;
    connected(events, id, false).await
}

/// Wait until the source reports `connected`; with `after_loss`, only a
/// `connected` that follows another state counts.
async fn connected(
    mut events: tokio::sync::broadcast::Receiver<CoreEvent>,
    id: SourceId,
    after_loss: bool,
) -> Result<(), CoreError> {
    tokio::time::timeout(WAIT, async {
        let mut lost = !after_loss;
        loop {
            match events.recv().await {
                Ok(CoreEvent::SourceState { info }) if info.id == id => match info.state {
                    SourceState::Connected if lost => return Ok(()),
                    SourceState::Connected => {}
                    SourceState::Error { code } => return Err(CoreError::new(code)),
                    _ => lost = true,
                },
                Err(RecvError::Closed) => return Err(CoreError::new(CoreErrorCode::NotRunning)),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| CoreError::new(CoreErrorCode::ConnectFailed))?
}

impl Host {
    /// Start the fixture's Twitch source: stand-in data, the stored main
    /// token (none stops the source with `session_missing`), then the saved
    /// source started again and connected. A signed-in source also waits for
    /// its EventSub subscriptions.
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
                    .sign_out(ADAPTER, SourceMode::Api, AccountRole::Main, None)
                    .await?;
            }
        }
        let id = match saved {
            Some(id) => id,
            None => {
                let id = handle
                    .source_add(ADAPTER, SourceMode::Api, CHANNEL, true, true)
                    .await?;
                *self.source.lock().unwrap() = Some(id);
                id
            }
        };
        restart(&handle, id).await?;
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

    /// Close the chat connection of the saved source and wait until the
    /// source reconnects.
    async fn drop_chat(&self, handle: CoreHandle) -> Result<Value, CoreError> {
        let id = (*self.source.lock().unwrap()).ok_or_else(|| bad_params("no source"))?;
        let events = handle.subscribe();
        self.standin.say("CLOSE");
        connected(events, id, true).await?;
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

impl Host {
    /// Start the fixture's YouTube source: the stand-in owner with one live
    /// broadcast, the stored main token with `scopes`, `stickers` as the
    /// sticker list, then the saved source of `input` (a handle or an
    /// channel address) started again. Its first
    /// chat answer, the backlog, is one item older than every fixture item.
    async fn youtube_source(&self, params: Value, handle: CoreHandle) -> Result<Value, CoreError> {
        let input = params["input"].as_str().unwrap_or_default().to_string();
        let saved: Vec<SourceId> = self
            .youtube_sources
            .lock()
            .unwrap()
            .values()
            .copied()
            .collect();
        for saved in saved {
            handle.source_stop(saved).await?;
        }
        let standin = &self.youtube;
        standin.reset();
        standin.owner_live();
        let backlog = json!({ "items": [{
            "id": "backlog",
            "snippet": { "type": "textMessageEvent", "publishedAt": "2026-01-01T09:00:00Z",
                "displayMessage": "backlog", "textMessageDetails": { "messageText": "backlog" } },
            "authorDetails": { "channelId": "UCbacklog", "displayName": "backlog_one" },
        }] });
        standin.answer("GET /liveChat/messages/stream", Answer::Live(backlog));
        standin.answer(
            "POST /liveChat/messages",
            Answer::Json(200, json!({ "id": "sent" })),
        );
        let stickers = params["stickers"].as_object();
        let list = stickers
            .into_iter()
            .flatten()
            .fold(String::new(), |list, (id, address)| {
                format!("{list}{id},{}\n", address.as_str().unwrap_or_default())
            });
        standin.answer("GET /stickers.csv", Answer::Text(list));
        let scopes = params["scopes"].as_array().into_iter().flatten();
        self.kit.credentials.set_api_token(
            YOUTUBE,
            AccountRole::Main,
            &ApiToken {
                access_token: "fixture-google-token".into(),
                scopes: scopes
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                ..ApiToken::default()
            },
        )?;
        let saved = self.youtube_sources.lock().unwrap().get(&input).copied();
        let id = match saved {
            Some(id) => id,
            None => {
                let id = handle
                    .source_add(YOUTUBE, SourceMode::Api, &input, true, true)
                    .await?;
                self.youtube_sources.lock().unwrap().insert(input, id);
                id
            }
        };
        restart(&handle, id).await?;
        if stickers.is_some() {
            // The list downloads beside the chat; let it land first.
            let _ = tokio::time::timeout(WAIT, async {
                while standin.seen("GET /stickers.csv").is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(json!({ "source": id.0 }))
    }

    /// Hand the open chat stream the fixture's `answers`, in order.
    fn youtube_items(&self, params: &Value) -> Result<Value, CoreError> {
        for answer in params["answers"]
            .as_array()
            .ok_or_else(|| bad_params("answers"))?
        {
            self.youtube.push(answer);
        }
        Ok(json!({ "state": true }))
    }

    /// The bodies of the chat sends so far, oldest first.
    fn youtube_sends(&self) -> Value {
        self.youtube
            .seen("POST /liveChat/messages")
            .into_iter()
            .map(|seen| seen.body)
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
            "twitch_drop" => Box::pin(async move { host.drop_chat(handle).await }),
            "youtube_source" => Box::pin(async move { host.youtube_source(params, handle).await }),
            "youtube_items" => Box::pin(async move { host.youtube_items(&params) }),
            "youtube_sends" => Box::pin(async move { Ok(host.youtube_sends()) }),
            // The OBS link and the session, as the app window drives them.
            "obs_configure" => Box::pin(async move {
                let config = serde_json::from_value(params).map_err(|_| bad_params("obs"))?;
                handle.obs_configure(Some(config), None).await?;
                Ok(json!({ "state": true }))
            }),
            "session_state" => Box::pin(async move { Ok(json!(handle.session_state().await?)) }),
            "session_stop" => Box::pin(async move { Ok(json!(handle.session_stop().await?)) }),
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
    let youtube = YouTubeStandin::default();
    let youtube_endpoints = runtime.block_on(youtube.serve());
    let kit = Kit::open(&profile);
    let adapters: Vec<Arc<dyn gdv_core::adapter::Adapter>> = vec![
        Arc::new(Twitch::with_endpoints(
            kit.clone(),
            standin.endpoints.clone(),
        )),
        Arc::new(YouTube::with_endpoints(kit.clone(), youtube_endpoints)),
    ];
    let host = Arc::new(Host {
        standin,
        youtube,
        kit: kit.clone(),
        source: Mutex::new(None),
        youtube_sources: Mutex::default(),
    });
    let core = match start_with_control(config, kit, adapters, Arc::new(Extension(host))) {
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
