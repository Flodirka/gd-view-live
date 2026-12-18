//! The adapter against a local Twitch stand-in on 127.0.0.1: Helix and token
//! validation over HTTP, the chat over an IRC WebSocket and EventSub over a
//! second WebSocket. Every case uses synthetic names, ids and tokens.

mod common;

use gdv_adapter_twitch::chat::{Chat, ChatSettings, Context};
use gdv_adapter_twitch::standin::{Answers, Standin, WAIT};
use gdv_adapter_twitch::{irc, Twitch};
use gdv_core::adapter::{AccountRole, Adapter, Engine, SendFlags, Source, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::handle::CoreEvent;
use gdv_core::kit::PayloadTexts;
use gdv_core::runtime::start_with_kit;
use gdv_core::{
    CoreConfig, CoreErrorCode, CoreHandle, Ingest, Kit, SourceId, SourceSignal, SourceSink,
    SourceState, StreamEdit, StreamEditField, StreamFields,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

const MAIN_TOKEN: &str = "standin-main-token-7f3a";

// Log capture: every line any test of this file logs at the app's level.

struct Capture(Mutex<Vec<String>>);

impl log::Log for Capture {
    /// The level of the app's file logger (`gdv_core::logging::init`).
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record.args().to_string());
    }
    fn flush(&self) {}
}

fn logs() -> &'static Capture {
    static CAPTURE: OnceLock<&'static Capture> = OnceLock::new();
    CAPTURE.get_or_init(|| {
        let capture: &'static Capture = Box::leak(Box::new(Capture(Mutex::new(Vec::new()))));
        let _ = log::set_logger(capture);
        log::set_max_level(log::LevelFilter::Info);
        capture
    })
}

fn assert_no_token_in_logs() {
    let lines = logs().0.lock().unwrap_or_else(|e| e.into_inner());
    for line in lines.iter() {
        assert!(
            !line.contains(MAIN_TOKEN),
            "a log line shows the token: {line}"
        );
    }
}

// The source under test.

struct Running {
    source: Box<dyn Source>,
    signals: mpsc::UnboundedReceiver<Ingest>,
    kit: Kit,
    profile: std::path::PathBuf,
}

impl Running {
    fn start(name: &str, standin: &Standin, token: Option<&str>) -> Self {
        let profile = gdv_core::temp_profile(name);
        let _ = std::fs::remove_dir_all(&profile);
        let kit = Kit::open(&profile);
        if let Some(token) = token {
            kit.credentials
                .set_api_token(
                    "twitch",
                    AccountRole::Main,
                    &ApiToken {
                        access_token: token.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let adapter = Twitch::with_endpoints(kit.clone(), standin.endpoints.clone());
        let (tx, signals) = mpsc::unbounded_channel();
        let source = adapter
            .start(
                SourceMode::Api,
                Engine::Api,
                SourceInput::Username("test_channel".into()),
                SourceSink::new(SourceId(71), Engine::Api, 1, tx),
            )
            .unwrap();
        Self {
            source,
            signals,
            kit,
            profile,
        }
    }

    async fn next(&mut self) -> SourceSignal {
        tokio::time::timeout(WAIT, self.signals.recv())
            .await
            .expect("no signal from the source")
            .unwrap()
            .signal
    }

    /// The next `count` payloads and deletes, in the parity form.
    async fn items(&mut self, count: usize) -> Vec<Value> {
        let mut items = Vec::new();
        while items.len() < count {
            match self.next().await {
                SourceSignal::Payload(mut payload) => {
                    payload.as_object_mut().unwrap().remove("tid");
                    items.push(json!({ "message": payload }));
                }
                SourceSignal::Delete(data) => items.push(json!({ "delete": data })),
                SourceSignal::Connected
                | SourceSignal::Lost(_)
                | SourceSignal::Connection { .. }
                | SourceSignal::Bound(_) => {}
                SourceSignal::Stream { .. } => {
                    panic!("unexpected stream report from the chat binding")
                }
                SourceSignal::Failed(error) => panic!("source failed: {}", error.code.as_str()),
            }
        }
        items
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

fn case_lines(case: &Value) -> Vec<String> {
    case["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().to_string())
        .collect()
}

/// A guest reads the chat with no token: anonymous log-on, every line of the
/// signed-out case arrives as 0.2.7 maps it, a dropped connection comes back,
/// no HTTP request goes out and a send is refused.
#[cfg(feature = "dev-read-other-channel")]
#[tokio::test]
async fn a_guest_reads_the_chat_and_reconnects() {
    logs();
    let mut standin = Standin::start(Answers::default()).await;
    let mut source = Running::start("twitch-standin-guest", &standin, None);

    assert_eq!(
        standin.heard("CAP REQ").await,
        "CAP REQ :twitch.tv/tags twitch.tv/commands twitch.tv/membership"
    );
    assert_eq!(standin.heard("PASS").await, "PASS SCHMOOPIIE");
    assert!(standin.heard("NICK").await.starts_with("NICK justinfan"));
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");
    assert_eq!(source.next().await, SourceSignal::Connected);

    standin.say("PING :tmi.twitch.tv");
    assert_eq!(standin.heard("PONG").await, "PONG :tmi.twitch.tv");

    let case = common::load("irc-signed-out");
    let want = common::expected("irc-signed-out");
    for line in case_lines(&case) {
        standin.say(&line);
    }
    let got = source.items(want.len()).await;
    common::check("irc-signed-out", got);

    // The loss shows until the chat joins again.
    standin.say("CLOSE");
    match source.next().await {
        SourceSignal::Lost(error) => assert_eq!(error.code, CoreErrorCode::ConnectionLost),
        other => panic!("expected the loss, got {other:?}"),
    }
    assert_eq!(standin.heard("PASS").await, "PASS SCHMOOPIIE");
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");
    assert_eq!(source.next().await, SourceSignal::Connected);

    let error = source
        .source
        .send("hello", SendFlags::default())
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::SessionMissing);
    assert!(
        standin.requests().is_empty(),
        "a guest makes no HTTP request"
    );
    assert_no_token_in_logs();
}

/// A signed-in source: token check, channel and badge reads, logged-on chat,
/// EventSub subscriptions by permission, an event, and a send through Helix.
#[tokio::test]
async fn a_signed_in_source_reads_chat_and_events_and_sends() {
    logs();
    let irc_case = common::load("irc-signed-in");
    let mut users: HashMap<String, Value> = irc_case["users"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(login, user)| (login.clone(), user.clone()))
        .collect();
    let events_case = common::load("eventsub-signed-in");
    for (login, user) in events_case["users"].as_object().unwrap() {
        users.insert(login.clone(), user.clone());
    }
    // Helix Get Users names the program; Get Channel Information does not.
    users.get_mut("test_channel").unwrap()["broadcaster_type"] = json!("affiliate");
    let scopes: Vec<&str> = gdv_adapter_twitch::MAIN_SCOPES.to_vec();
    let mut standin = Standin::start(Answers {
        tokens: HashMap::from([(
            MAIN_TOKEN.to_string(),
            json!({ "client_id": "client-one", "login": "test_channel", "user_id": "1001", "scopes": scopes }),
        )]),
        users,
        badges: irc_case["badges"].clone(),
        // Refused subscriptions keep the IRC copies of events, as the case
        // records them.
        subscribe_status: 403,
        ..Answers::default()
    })
    .await;
    let mut source = Running::start("twitch-standin-signed-in", &standin, Some(MAIN_TOKEN));

    assert_eq!(
        standin.heard("PASS").await,
        format!("PASS oauth:{MAIN_TOKEN}")
    );
    assert_eq!(standin.heard("NICK").await, "NICK test_channel");
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");
    assert_eq!(source.next().await, SourceSignal::Connected);
    let validate = standin
        .requests()
        .into_iter()
        .find(|r| r.path == "/validate")
        .expect("the token is checked");
    assert_eq!(
        validate.headers["authorization"],
        format!("OAuth {MAIN_TOKEN}")
    );

    // Chat: what reaches the sink equals the pure mapping fed the same lines
    // and the same Helix answers (the parity tests tie that mapping to 0.2.7).
    let lines = case_lines(&irc_case);
    let directory = common::directory(&irc_case);
    let texts = PayloadTexts::default();
    let settings = ChatSettings::default();
    let none = HashSet::new();
    let mut chat = Chat::default();
    let mut want = Vec::new();
    for line in &lines {
        let ctx = Context {
            settings: &settings,
            texts: &texts,
            directory: &directory,
            subscriptions: &none,
            now_ms: 0.0,
        };
        want.extend(
            chat.line(&irc::parse(line).unwrap(), &ctx)
                .map(common::item),
        );
        standin.say(line);
    }
    assert!(!want.is_empty());
    let got = source.items(want.len()).await;
    for (index, (got, want)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "signed-in chat item {index}");
    }

    // EventSub: the subscriptions 0.2.7 asks for as the broadcaster of an
    // affiliate channel, then a follow arrives as 0.2.7 maps it.
    standin
        .wait_for_request("POST", "/helix/eventsub/subscriptions", 13)
        .await;
    let subscription = standin
        .requests()
        .into_iter()
        .find(|r| r.path.starts_with("/helix/eventsub"))
        .unwrap();
    assert_eq!(subscription.body["transport"]["session_id"], "session-1");
    assert_eq!(subscription.headers["client-id"], "client-one");
    let follow = events_case["frames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f.pointer("/metadata/subscription_type") == Some(&json!("channel.follow")))
        .unwrap()
        .clone();
    standin.events_say.send(follow.to_string()).unwrap();
    let got = source.items(1).await;
    let want = common::expected("eventsub-signed-in");
    assert_eq!(got[0], want[0], "the follow event");

    // Send through Helix as the main account.
    source
        .source
        .send("hello there", SendFlags::default())
        .await
        .unwrap();
    let sent = standin
        .requests()
        .into_iter()
        .find(|r| r.path == "/helix/chat/messages")
        .expect("a chat send");
    assert_eq!(
        sent.body,
        json!({ "broadcaster_id": "1001", "sender_id": "1001", "message": "hello there" })
    );
    assert_eq!(
        sent.headers["authorization"],
        format!("Bearer {MAIN_TOKEN}")
    );
    assert_eq!(sent.headers["client-id"], "client-one");
    assert_no_token_in_logs();
}

/// A stored token that Twitch refuses fails the source with
/// `session_expired`; the chat does not connect.
#[tokio::test]
async fn a_refused_token_fails_the_source() {
    logs();
    let standin = Standin::start(Answers::default()).await;
    let mut source = Running::start("twitch-standin-refused", &standin, Some(MAIN_TOKEN));
    match source.next().await {
        SourceSignal::Failed(error) => assert_eq!(error.code, CoreErrorCode::SessionExpired),
        other => panic!("expected a failure, got {other:?}"),
    }
    let mut irc_heard = standin.irc_heard;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(irc_heard.try_recv().is_err(), "no chat connection");
    assert_no_token_in_logs();
}

// Round 3: stop, sign-out, subscription eligibility, revocation, redelivery,
// slow Helix.

/// The validation answer of the main token, with every main scope.
fn main_account() -> HashMap<String, Value> {
    let scopes: Vec<&str> = gdv_adapter_twitch::MAIN_SCOPES.to_vec();
    HashMap::from([(
        MAIN_TOKEN.to_string(),
        json!({ "client_id": "client-one", "login": "test_channel", "user_id": "1001", "scopes": scopes }),
    )])
}

/// The Helix users of the signed-in cases; the channel has `broadcaster_type`.
fn case_users(broadcaster_type: &str) -> HashMap<String, Value> {
    let mut users = HashMap::new();
    for case in ["irc-signed-in", "eventsub-signed-in"] {
        for (login, user) in common::load(case)["users"].as_object().unwrap() {
            users.insert(login.clone(), user.clone());
        }
    }
    users.get_mut("test_channel").unwrap()["broadcaster_type"] = json!(broadcaster_type);
    users
}

/// A core with the Twitch adapter on the stand-in, as the app registers it.
struct Core {
    handle: CoreHandle,
    events: broadcast::Receiver<CoreEvent>,
    kit: Kit,
    profile: std::path::PathBuf,
}

impl Core {
    fn start(name: &str, standin: &Standin, token: Option<&str>) -> Self {
        Self::start_with_saved(name, standin, token, &[])
    }

    fn start_with_saved(
        name: &str,
        standin: &Standin,
        token: Option<&str>,
        saved: &[gdv_core::runner::SavedSource],
    ) -> Self {
        let profile = gdv_core::temp_profile(name);
        let _ = std::fs::remove_dir_all(&profile);
        if !saved.is_empty() {
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(
                profile.join(gdv_core::runner::SOURCES_FILE),
                serde_json::to_vec(&json!({ "version": 1, "sources": saved })).unwrap(),
            )
            .unwrap();
        }
        let kit = Kit::open(&profile);
        if let Some(token) = token {
            kit.credentials
                .set_api_token(
                    "twitch",
                    AccountRole::Main,
                    &ApiToken {
                        access_token: token.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let config = CoreConfig {
            profile: Some(profile.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(profile.clone()),
            test_control_port: None,
        };
        let adapter = Arc::new(Twitch::with_endpoints(
            kit.clone(),
            standin.endpoints.clone(),
        ));
        let handle = start_with_kit(config, kit.clone(), vec![adapter]).unwrap();
        let events = handle.subscribe();
        Self {
            handle,
            events,
            kit,
            profile,
        }
    }

    /// Save the source and start it, as the window does.
    async fn start_source(&mut self) -> SourceId {
        let id = self
            .handle
            .source_add("twitch", SourceMode::Api, "test_channel", true, true)
            .await
            .unwrap();
        self.handle.source_restart(id).await.unwrap();
        self.wait_for(id, &SourceState::Connected).await;
        id
    }

    async fn wait_for(&mut self, id: SourceId, state: &SourceState) {
        let events = &mut self.events;
        tokio::time::timeout(WAIT, async {
            loop {
                if let Ok(CoreEvent::SourceState { info }) = events.recv().await {
                    if info.id == id && &info.state == state {
                        return;
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {state:?}"));
    }

    /// Chat texts the hub published within `wait`.
    async fn published_within(&mut self, wait: Duration) -> Vec<String> {
        let mut texts = Vec::new();
        let until = tokio::time::Instant::now() + wait;
        while let Ok(event) = tokio::time::timeout_at(until, self.events.recv()).await {
            if let Ok(CoreEvent::Message { payload, .. }) = event {
                texts.push(payload["chatmessage"].as_str().unwrap_or("").to_string());
            }
        }
        texts
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

/// A chat line from a viewer that the cases do not name.
fn privmsg(n: usize, text: &str) -> String {
    format!(
        "@badge-info=;badges=;color=;display-name=Viewer_{n};emotes=;id=00000000-0000-4000-8000-{n:012};mod=0;room-id=1001;subscriber=0;tmi-sent-ts=1700000000000;turbo=0;user-id={};user-type= :viewer_{n}!viewer_{n}@viewer_{n}.tmi.twitch.tv PRIVMSG #test_channel :{text}",
        5000 + n
    )
}

#[cfg(not(feature = "dev-read-other-channel"))]
#[tokio::test]
async fn a_legacy_profile_keeps_both_rows_and_starts_one_twitch_source() {
    use gdv_core::runner::{SavedSource, SourceStore};

    let mut standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let first = SourceId(71);
    let second = SourceId(72);
    let saved =
        [(second, "old_other_channel"), (first, "test_channel")].map(|(id, login)| SavedSource {
            label: String::new(),
            id,
            adapter_id: "twitch".into(),
            mode: SourceMode::Api,
            input: SourceInput::Username(login.into()),
            enabled: true,
            send: true,
        });
    let mut core =
        Core::start_with_saved("twitch-legacy-binding", &standin, Some(MAIN_TOKEN), &saved);
    let session = core.handle.session_start().await.unwrap();
    assert_eq!(session.source_ids, [first]);
    assert_eq!(session.failures.len(), 1);
    assert_eq!(session.failures[0].source_id, second);
    assert_eq!(session.failures[0].code, CoreErrorCode::SourceExists);
    core.wait_for(first, &SourceState::Connected).await;
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");

    let blocked = core.handle.source_restart(second).await.unwrap_err();
    assert_eq!(blocked.code, CoreErrorCode::SourceExists);
    assert_eq!(
        standin
            .heard_within("JOIN", Duration::from_millis(100))
            .await,
        0
    );
    assert_eq!(
        standin
            .requests()
            .iter()
            .filter(|r| r.path == "/validate")
            .count(),
        1
    );
    core.handle
        .source_edit(second, SourceMode::Api, "old_other_channel", false, true)
        .await
        .unwrap();
    let store = SourceStore::open(&core.profile);
    assert_eq!(store.list().len(), 2);
    assert!(
        !store
            .list()
            .iter()
            .find(|row| row.id == second)
            .unwrap()
            .enabled
    );

    core.handle.source_stop(first).await.unwrap();
    core.handle.source_restart(second).await.unwrap();
    core.wait_for(second, &SourceState::Connected).await;
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");
    core.handle.shutdown().await.unwrap();
}

/// `source_stop` ends the chat connection and its retries; after a restart
/// one connection runs, and each message reaches the hub once.
#[tokio::test]
async fn stop_and_restart_through_the_core_leave_one_connection() {
    let mut standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-standin-stop", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");

    core.handle.source_stop(id).await.unwrap();
    let _ = standin.irc_say.send("CLOSE".into());
    assert_eq!(
        standin.heard_within("JOIN", Duration::from_secs(3)).await,
        0,
        "a stopped source does not reconnect"
    );

    core.handle.source_restart(id).await.unwrap();
    core.wait_for(id, &SourceState::Connected).await;
    assert_eq!(
        standin
            .heard_within("JOIN", Duration::from_millis(200))
            .await,
        1
    );
    core.handle.source_restart(id).await.unwrap();
    core.wait_for(id, &SourceState::Connected).await;
    standin
        .heard_within("JOIN", Duration::from_millis(200))
        .await;
    // Every open chat connection hears the close; only the live start joins
    // again.
    standin.say("CLOSE");
    assert_eq!(
        standin.heard_within("JOIN", Duration::from_secs(3)).await,
        1
    );
    core.wait_for(id, &SourceState::Connected).await;
    standin.say(&privmsg(1, "once"));
    assert_eq!(
        core.published_within(Duration::from_millis(500)).await,
        vec!["once"]
    );
    core.handle.shutdown().await.unwrap();
}

/// Signing out stops the use of the main token. Signing in again restores
/// the ability to send to its channel.
#[tokio::test]
async fn signout_ends_the_use_of_the_token() {
    let mut standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-standin-signout", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    core.handle.send_text(id, "before", false).await.unwrap();
    assert_eq!(standin.chat_sends(), 1);

    core.handle
        .signout("twitch", SourceMode::Api, AccountRole::Main)
        .await
        .unwrap();
    assert_eq!(
        standin.heard("PASS").await,
        format!("PASS oauth:{MAIN_TOKEN}")
    );
    if cfg!(feature = "dev-read-other-channel") {
        assert_eq!(standin.heard("PASS").await, "PASS SCHMOOPIIE");
        core.wait_for(id, &SourceState::Connected).await;
        let error = core.handle.send_text(id, "after", false).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SessionMissing);
    } else {
        core.wait_for(
            id,
            &SourceState::Error {
                code: CoreErrorCode::SessionMissing,
            },
        )
        .await;
        assert_eq!(
            standin
                .heard_within("PASS", Duration::from_millis(100))
                .await,
            0
        );
    }
    assert_eq!(standin.chat_sends(), 1);
    assert!(core.handle.accounts().await.unwrap().is_empty());

    // Sign in again: the token lands in the vault (the browser part of the
    // sign-in is the kit's) and the source starts again with it.
    core.kit
        .credentials
        .set_api_token(
            "twitch",
            AccountRole::Main,
            &ApiToken {
                access_token: MAIN_TOKEN.into(),
                ..Default::default()
            },
        )
        .unwrap();
    core.handle.source_restart(id).await.unwrap();
    core.wait_for(id, &SourceState::Connected).await;
    core.handle.send_text(id, "again", false).await.unwrap();
    assert_eq!(standin.chat_sends(), 2);
    core.handle.shutdown().await.unwrap();
    assert_no_token_in_logs();
}

#[tokio::test]
async fn pending_bot_validation_cannot_send_after_signout() {
    const BOT_TOKEN: &str = "standin-pending-bot-token";
    let mut tokens = main_account();
    tokens.insert(
        BOT_TOKEN.into(),
        json!({ "client_id": "client-one", "login": "test_bot", "user_id": "1002",
                "scopes": ["user:write:chat", "user:bot"] }),
    );
    let answers = Answers {
        tokens,
        users: case_users("affiliate"),
        ..Answers::default()
    };
    let standin = Standin::start(answers.clone()).await;
    let mut core = Core::start("twitch-standin-pending-bot", &standin, Some(MAIN_TOKEN));
    core.kit
        .credentials
        .set_api_token(
            "twitch",
            AccountRole::Bot,
            &ApiToken {
                access_token: BOT_TOKEN.into(),
                ..Default::default()
            },
        )
        .unwrap();
    let id = core.start_source().await;
    standin.clear_requests();
    standin.set_answers(Answers {
        validate_delay: Duration::from_secs(1),
        ..answers
    });
    let handle = core.handle.clone();
    let pending = tokio::spawn(async move { handle.send_text(id, "pending", true).await });
    standin.wait_for_request("GET", "/validate", 1).await;
    core.handle
        .signout("twitch", SourceMode::Api, AccountRole::Bot)
        .await
        .unwrap();
    assert_eq!(standin.chat_sends(), 0);
    let result = tokio::time::timeout(WAIT, pending).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(standin.chat_sends(), 0, "send used the removed bot token");
    assert_eq!(result.unwrap_err().code, CoreErrorCode::NotRunning);
    core.handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn irc_loss_does_not_wait_for_avatar_lookup() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        users_delay: Duration::from_secs(2),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-standin-irc-loss", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    standin.clear_requests();
    standin.say(&privmsg(99, "while lookup waits"));
    standin.wait_for_request("GET", "/helix/users", 1).await;
    standin.say("CLOSE");
    tokio::time::timeout(
        Duration::from_millis(500),
        core.wait_for(
            id,
            &SourceState::Reconnecting {
                code: CoreErrorCode::ConnectionLost,
            },
        ),
    )
    .await
    .expect("IRC loss waited for the avatar lookup");
    core.handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn full_capture_queue_releases_the_lookup_and_drains_in_order() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut source = Running::start("twitch-standin-queue-full", &standin, Some(MAIN_TOKEN));
    assert_eq!(source.next().await, SourceSignal::Connected);
    standin.set_answers(Answers {
        users_delay: Duration::from_secs(2),
        ..Answers::default()
    });
    standin.clear_requests();
    standin.say(&privmsg(0, "line 0"));
    standin.wait_for_request("GET", "/helix/users", 1).await;
    const COUNT: usize = 250;
    let burst = (1..COUNT)
        .map(|n| privmsg(n, &format!("line {n}")))
        .collect::<Vec<_>>()
        .join("\r\n");
    standin.say(&burst);
    let first = tokio::time::timeout(Duration::from_millis(500), source.items(1))
        .await
        .expect("a full queue did not release the slow lookup");
    let rest = source.items(COUNT - 1).await;
    for (n, item) in first.into_iter().chain(rest).enumerate() {
        assert_eq!(item["message"]["chatmessage"], json!(format!("line {n}")));
    }
    source.source.stop();
}

#[tokio::test]
async fn eventsub_loss_and_recovery_leave_irc_connected() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-standin-events-loss", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    let mut events = core.handle.subscribe();
    standin
        .wait_for_subscription("channel.hype_train.end")
        .await;
    standin.events_say.send("CLOSE".into()).unwrap();
    tokio::time::timeout(WAIT, async {
        let mut lost = false;
        loop {
            if let CoreEvent::SourceConnection {
                source_id,
                connection,
                available,
            } = events.recv().await.unwrap()
            {
                assert_eq!(source_id, id);
                assert_eq!(connection, "eventsub");
                assert_eq!(
                    core.handle.source_state(id).await.unwrap(),
                    SourceState::Connected
                );
                if lost && available {
                    return;
                }
                lost |= !available;
            }
        }
    })
    .await
    .expect("no EventSub loss and recovery");
    core.handle.shutdown().await.unwrap();
}

/// A validation that ends after a sign-out or a new sign-in writes nothing
/// back to the vault.
#[tokio::test]
async fn a_late_validation_writes_no_removed_or_replaced_token() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        validate_delay: Duration::from_millis(500),
        ..Answers::default()
    })
    .await;

    let mut source = Running::start("twitch-standin-late-out", &standin, Some(MAIN_TOKEN));
    tokio::time::sleep(Duration::from_millis(200)).await;
    source
        .kit
        .credentials
        .sign_out("twitch", SourceMode::Api, AccountRole::Main, None)
        .await
        .unwrap();
    assert_eq!(source.next().await, SourceSignal::Connected);
    assert_eq!(
        source
            .kit
            .credentials
            .api_token("twitch", AccountRole::Main)
            .unwrap(),
        None
    );

    let source = Running::start("twitch-standin-late-new", &standin, Some(MAIN_TOKEN));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let newer = ApiToken {
        access_token: "standin-newer-token".into(),
        ..Default::default()
    };
    source
        .kit
        .credentials
        .set_api_token("twitch", AccountRole::Main, &newer)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        source
            .kit
            .credentials
            .api_token("twitch", AccountRole::Main)
            .unwrap(),
        Some(newer)
    );
}

/// Subscription events follow `broadcaster_type` of the channel's user
/// record: asked for an affiliate or a partner, not for a channel in
/// neither program.
#[tokio::test]
async fn subscription_events_follow_the_user_record() {
    const SUBSCRIPTIONS: [&str; 3] = [
        "channel.subscribe",
        "channel.subscription.gift",
        "channel.subscription.message",
    ];
    for (kind, eligible) in [("affiliate", true), ("partner", true), ("", false)] {
        let standin = Standin::start(Answers {
            tokens: main_account(),
            users: case_users(kind),
            ..Answers::default()
        })
        .await;
        let _source = Running::start(
            &format!("twitch-standin-program-{kind}"),
            &standin,
            Some(MAIN_TOKEN),
        );
        // The last subscription 0.2.7 asks for.
        standin
            .wait_for_subscription("channel.hype_train.end")
            .await;
        let asked = standin.subscriptions();
        for subscription in SUBSCRIPTIONS {
            assert_eq!(
                asked.iter().any(|a| a == subscription),
                eligible,
                "{subscription} for broadcaster_type {kind:?}"
            );
        }
        assert!(
            !standin
                .requests()
                .iter()
                .any(|r| r.path.starts_with("/helix/channels")),
            "the program comes from the user record"
        );
    }
}

/// The new-subscriber line of the signed-in IRC case.
fn sub_line() -> String {
    case_lines(&common::load("irc-signed-in"))
        .into_iter()
        .find(|line| line.contains("msg-id=sub;"))
        .unwrap()
}

/// While `channel.subscribe` is active the IRC sub notice is skipped (0.2.7
/// skips it the same way); after Twitch revokes the subscription, the IRC
/// copy shows again.
#[tokio::test]
async fn a_revoked_subscription_brings_back_the_irc_copy() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut source = Running::start("twitch-standin-revoke", &standin, Some(MAIN_TOKEN));
    assert_eq!(source.next().await, SourceSignal::Connected);
    standin
        .wait_for_subscription("channel.hype_train.end")
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    standin.say(&sub_line());
    standin.say(&privmsg(1, "marker one"));
    let got = source.items(1).await;
    assert_eq!(got[0]["message"]["chatmessage"], "marker one");

    let revocation = json!({
        "metadata": { "message_id": "r-1", "message_type": "revocation", "subscription_type": "channel.subscribe" },
        "payload": { "subscription": { "id": "s-sub", "type": "channel.subscribe", "status": "authorization_revoked", "version": "1" } }
    });
    standin.events_say.send(revocation.to_string()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    standin.say(&sub_line());
    let got = source.items(1).await;
    assert_eq!(got[0]["message"]["event"], "new_subscriber");
}

/// A notification Twitch sends twice with one `message_id` is passed on once.
#[tokio::test]
async fn a_redelivered_notification_arrives_once() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        ..Answers::default()
    })
    .await;
    let mut source = Running::start("twitch-standin-redeliver", &standin, Some(MAIN_TOKEN));
    assert_eq!(source.next().await, SourceSignal::Connected);
    standin
        .wait_for_subscription("channel.hype_train.end")
        .await;
    let follow = common::load("eventsub-signed-in")["frames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f.pointer("/metadata/subscription_type") == Some(&json!("channel.follow")))
        .unwrap()
        .clone();
    let mut other = follow.clone();
    other["metadata"]["message_id"] = json!("redelivery-other");
    other["payload"]["event"]["user_name"] = json!("Viewer_Other");
    other["payload"]["event"]["user_login"] = json!("viewer_other");
    for frame in [&follow, &follow, &other] {
        standin.events_say.send(frame.to_string()).unwrap();
    }
    let got = source.items(2).await;
    assert_ne!(
        got[0]["message"]["chatname"], got[1]["message"]["chatname"],
        "the second item is the other follow, not the copy"
    );
}

/// With a cold cache and a Helix that takes 400 ms per users read, chat at
/// 10 messages per second from new users arrives in order and on time, and a
/// send does not wait for the lookups.
#[tokio::test]
async fn slow_helix_keeps_chat_in_order_and_on_time() {
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        users_delay: Duration::from_millis(400),
        ..Answers::default()
    })
    .await;
    let mut source = Running::start("twitch-standin-slow", &standin, Some(MAIN_TOKEN));
    assert_eq!(source.next().await, SourceSignal::Connected);

    const COUNT: usize = 30;
    let mut said = Vec::new();
    let mut arrived = Vec::new();
    let mut send_took = Duration::ZERO;
    for n in 0..COUNT {
        said.push(Instant::now());
        standin.say(&privmsg(n, &format!("line {n}")));
        if n == COUNT / 2 {
            let started = Instant::now();
            source
                .source
                .send("while busy", SendFlags::default())
                .await
                .unwrap();
            send_took = started.elapsed();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        while let Ok(Some(ingest)) =
            tokio::time::timeout(Duration::ZERO, source.signals.recv()).await
        {
            if let SourceSignal::Payload(payload) = ingest.signal {
                arrived.push((payload["chatmessage"].clone(), Instant::now()));
            }
        }
    }
    while arrived.len() < COUNT {
        match source.next().await {
            SourceSignal::Payload(payload) => {
                arrived.push((payload["chatmessage"].clone(), Instant::now()))
            }
            SourceSignal::Failed(error) => panic!("source failed: {}", error.code.as_str()),
            _ => {}
        }
    }
    let mut slowest = Duration::ZERO;
    for (n, (text, at)) in arrived.iter().enumerate() {
        assert_eq!(text, &json!(format!("line {n}")), "order");
        slowest = slowest.max(at.saturating_duration_since(said[n]));
    }
    // One lookup limit (1 s) for the batch plus the batch before it.
    assert!(
        slowest < Duration::from_millis(2_300),
        "slowest {slowest:?}"
    );
    assert!(
        send_took < Duration::from_millis(600),
        "send took {send_took:?}"
    );
}

// T183: the stream state.

/// A live broadcast as Get Streams lists it.
fn live_stream(started_at: &str, viewers: u64) -> Value {
    json!({
        "id": "s-1", "user_id": "1001", "user_login": "test_channel", "type": "live",
        "title": "Listed title", "game_name": "Listed game",
        "viewer_count": viewers, "started_at": started_at
    })
}

/// An EventSub notification of `kind` for the test channel.
fn stream_notification(id: &str, kind: &str, event: Value) -> String {
    json!({
        "metadata": { "message_id": id, "message_type": "notification", "subscription_type": kind },
        "payload": { "subscription": { "type": kind, "version": "1" }, "event": event }
    })
    .to_string()
}

impl Core {
    /// The next snapshot that `pass` accepts.
    async fn snapshot_where(
        subscription: &mut gdv_core::StreamSubscription,
        pass: impl Fn(&gdv_core::StreamSnapshot) -> bool,
    ) -> gdv_core::StreamSnapshot {
        tokio::time::timeout(WAIT, async {
            loop {
                if let Ok(CoreEvent::StreamSnapshot { snapshot }) = subscription.recv().await {
                    if pass(&snapshot) {
                        return snapshot;
                    }
                }
            }
        })
        .await
        .expect("no such snapshot")
    }

    /// Wait for the online or offline event of `id`.
    async fn wait_broadcast(&mut self, id: SourceId, online: bool) {
        let events = &mut self.events;
        tokio::time::timeout(WAIT, async {
            loop {
                match events.recv().await {
                    Ok(CoreEvent::StreamOnline { source_id }) if online && source_id == id => {
                        return
                    }
                    Ok(CoreEvent::StreamOffline { source_id }) if !online && source_id == id => {
                        return
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no stream online={online}"));
    }

    /// The online (`true`) and offline (`false`) events of `id` within `wait`.
    async fn broadcasts_within(&mut self, id: SourceId, wait: Duration) -> Vec<bool> {
        let mut seen = Vec::new();
        let until = tokio::time::Instant::now() + wait;
        while let Ok(event) = tokio::time::timeout_at(until, self.events.recv()).await {
            match event {
                Ok(CoreEvent::StreamOnline { source_id }) if source_id == id => seen.push(true),
                Ok(CoreEvent::StreamOffline { source_id }) if source_id == id => seen.push(false),
                _ => {}
            }
        }
        seen
    }

    /// Run one poll now: the last consumer leaves, which stops the poll job,
    /// and a new consumer starts a job that reads at once.
    async fn poll_now(
        &self,
        standin: &Standin,
        subscription: gdv_core::StreamSubscription,
    ) -> gdv_core::StreamSubscription {
        drop(subscription);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let reads = helix_reads(standin, "/helix/streams");
        let subscription = self.handle.subscribe_stream();
        tokio::time::timeout(WAIT, async {
            while helix_reads(standin, "/helix/streams") == reads {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("no poll");
        subscription
    }
}

fn helix_reads(standin: &Standin, route: &str) -> usize {
    standin
        .requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path.starts_with(route))
        .count()
}

/// The channel owner's source: no read before a stream consumer subscribes;
/// then live state, title, category, viewers and start time; an EventSub end
/// clears the count while Get Streams still lists the broadcast; an edit
/// returns the state Twitch confirms; an EventSub start goes live again.
#[tokio::test]
async fn the_owner_source_reads_and_edits_the_stream_state() {
    logs();
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        stream: live_stream("2026-12-09T18:00:00Z", 0),
        channel: json!({ "title": "Channel title", "game_id": "1", "game_name": "Old game", "tags": ["Art", "Coop"] }),
        categories: json!([
            { "id": "2", "name": "Just Chatting Extra" },
            { "id": "3", "name": "Just Chatting" }
        ]),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-stream-owner", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    standin.wait_for_subscription("stream.offline").await;

    // No consumer, no stream read.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(helix_reads(&standin, "/helix/streams"), 0);
    assert_eq!(helix_reads(&standin, "/helix/channels"), 0);

    let mut subscription = core.handle.subscribe_stream();
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources.iter().any(|s| s.fields.live.is_some())
    })
    .await;
    let source = &snapshot.sources[0];
    assert_eq!(source.source_id, id);
    assert_eq!(source.adapter_id, "twitch");
    assert_eq!(
        source.fields,
        StreamFields {
            live: Some(true),
            title: Some("Channel title".into()),
            category: Some("Old game".into()),
            tags: Some(vec!["Art".into(), "Coop".into()]),
            viewers: Some(0),
            started_at: Some("2026-12-09T18:00:00Z".into()),
            ..Default::default()
        }
    );
    assert_eq!(
        source.stream.edit,
        vec![
            StreamEditField::Title,
            StreamEditField::Category,
            StreamEditField::Tags,
            StreamEditField::Language,
            StreamEditField::Labels,
            StreamEditField::Branded,
        ]
    );
    assert_eq!((snapshot.viewers_total, snapshot.partial), (0, false));
    core.wait_broadcast(id, true).await;
    // One read per interval (30 s), not more.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(helix_reads(&standin, "/helix/streams"), 1);

    // The end, while Get Streams still lists the broadcast.
    standin
        .events_say
        .send(stream_notification(
            "n-off",
            "stream.offline",
            json!({ "broadcaster_user_id": "1001", "broadcaster_user_login": "test_channel" }),
        ))
        .unwrap();
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.live == Some(false)
    })
    .await;
    assert_eq!(snapshot.sources[0].fields.viewers, None);
    assert_eq!(snapshot.sources[0].fields.started_at, None);
    assert_eq!(
        snapshot.sources[0].fields.title.as_deref(),
        Some("Channel title")
    );
    core.wait_broadcast(id, false).await;

    // The edit: blank-trimmed title, the exact category name over the first
    // search result. The confirmed read still counts the listed broadcast
    // as ended.
    core.handle
        .stream_edit(
            id,
            StreamEdit {
                title: Some("  New title ".into()),
                category: Some("just chatting".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let patch = standin
        .requests()
        .into_iter()
        .find(|r| r.method == "PATCH")
        .expect("a channel edit");
    assert_eq!(patch.path, "/helix/channels?broadcaster_id=1001");
    assert_eq!(patch.body, json!({ "title": "New title", "game_id": "3" }));
    assert_eq!(
        patch.headers["authorization"],
        format!("Bearer {MAIN_TOKEN}")
    );
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.title.as_deref() == Some("New title")
    })
    .await;
    assert_eq!(
        snapshot.sources[0].fields.category.as_deref(),
        Some("Just Chatting")
    );
    assert_eq!(snapshot.sources[0].fields.live, Some(false));

    // Tags are the full new list; labels switch every settable label.
    core.handle
        .stream_edit(
            id,
            StreamEdit {
                tags: Some(vec![" Art ".into(), "art".into(), "".into()]),
                language: Some("DE".into()),
                labels: Some(vec!["Gambling".into()]),
                branded: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let patch = standin
        .requests()
        .into_iter()
        .rev()
        .find(|r| r.method == "PATCH")
        .expect("a second channel edit");
    let labels: Vec<_> = gdv_adapter_twitch::stream::LABELS
        .iter()
        .map(|id| json!({ "id": id, "is_enabled": *id == "Gambling" }))
        .collect();
    assert_eq!(
        patch.body,
        json!({ "tags": ["Art"], "broadcaster_language": "de",
            "content_classification_labels": labels, "is_branded_content": true })
    );
    let refused = core
        .handle
        .stream_edit(
            id,
            StreamEdit {
                labels: Some(vec!["MatureGame".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, CoreErrorCode::StreamEditRefused);

    // A tag Twitch does not take refuses the edit before the request.
    let refused = core
        .handle
        .stream_edit(
            id,
            StreamEdit {
                tags: Some(vec!["co-op".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code, CoreErrorCode::StreamEditRefused);

    let error = core
        .handle
        .stream_edit(
            id,
            StreamEdit {
                title: Some("  ".into()),
                category: Some("Just Chatting Extra".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::StreamEditRefused);
    assert_eq!(
        standin
            .requests()
            .iter()
            .filter(|request| request.method == "PATCH")
            .count(),
        2,
        "an empty title must refuse the whole edit"
    );

    core.handle
        .stream_edit(
            id,
            StreamEdit {
                title: Some("Title after clearing category".into()),
                category: Some("  ".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let patch = standin
        .requests()
        .into_iter()
        .rfind(|request| request.method == "PATCH")
        .expect("a channel edit");
    assert_eq!(
        patch.body,
        json!({ "title": "Title after clearing category", "game_id": "0" })
    );
    let snapshot = Core::snapshot_where(&mut subscription, |snapshot| {
        snapshot.sources[0].fields.title.as_deref() == Some("Title after clearing category")
    })
    .await;
    assert_eq!(snapshot.sources[0].fields.category, None);

    // A category Twitch does not know is refused with its name.
    standin.edit_answers(|answers| answers.categories = json!([]));
    let error = core
        .handle
        .stream_edit(
            id,
            StreamEdit {
                title: None,
                category: Some("No such game".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::StreamEditRefused);
    assert_eq!(error.data, json!({ "category_not_found": "No such game" }));

    // A new broadcast that Get Streams does not list yet: live from the
    // event, the count unknown until a read lists it.
    standin.edit_answers(|answers| answers.stream = Value::Null);
    standin
        .events_say
        .send(stream_notification(
            "n-on",
            "stream.online",
            json!({ "broadcaster_user_id": "1001", "type": "live", "started_at": "2026-12-09T20:00:00Z" }),
        ))
        .unwrap();
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.live == Some(true)
    })
    .await;
    assert_eq!(
        snapshot.sources[0].fields.started_at.as_deref(),
        Some("2026-12-09T20:00:00Z")
    );
    assert_eq!(snapshot.sources[0].fields.viewers, None);
    assert!(snapshot.partial);
    core.wait_broadcast(id, true).await;

    // A poll while Get Streams still lists nothing keeps the pushed start.
    let subscription = core.poll_now(&standin, subscription).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let fields = core.handle.stream_snapshot().await.unwrap().sources[0]
        .fields
        .clone();
    assert_eq!(fields.live, Some(true));
    assert_eq!(fields.started_at.as_deref(), Some("2026-12-09T20:00:00Z"));
    assert_eq!(fields.viewers, None);
    assert_eq!(
        core.broadcasts_within(id, Duration::from_millis(300)).await,
        Vec::<bool>::new(),
        "the poll changed the broadcast state"
    );

    // Get Streams lists the broadcast: the count appears, no second start.
    standin.edit_answers(|answers| answers.stream = live_stream("2026-12-09T20:00:00Z", 7));
    let mut subscription = core.poll_now(&standin, subscription).await;
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.viewers == Some(7)
    })
    .await;
    assert_eq!(snapshot.sources[0].fields.live, Some(true));
    assert_eq!(
        core.broadcasts_within(id, Duration::from_millis(300)).await,
        Vec::<bool>::new(),
        "the listing changed the broadcast state"
    );
    assert_no_token_in_logs();
}

/// A quick restart: Get Streams still lists the ended broadcast when the
/// new start arrives. The ended broadcast never ends the new hold, so the
/// source stays live with the new start time until Get Streams lists the new
/// broadcast, and the core fires no second end or start.
#[tokio::test]
async fn a_quick_restart_keeps_the_new_broadcast_live() {
    logs();
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        stream: live_stream("2026-12-09T18:00:00Z", 5),
        channel: json!({ "title": "Channel title", "game_id": "1", "game_name": "Old game" }),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-stream-restart", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    standin.wait_for_subscription("stream.offline").await;
    let mut subscription = core.handle.subscribe_stream();
    Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.viewers == Some(5)
    })
    .await;
    core.wait_broadcast(id, true).await;

    // The end, while Get Streams lists broadcast A.
    standin
        .events_say
        .send(stream_notification(
            "n-off",
            "stream.offline",
            json!({ "broadcaster_user_id": "1001", "broadcaster_user_login": "test_channel" }),
        ))
        .unwrap();
    core.wait_broadcast(id, false).await;

    // The start of broadcast B, while Get Streams still lists A.
    standin
        .events_say
        .send(stream_notification(
            "n-on",
            "stream.online",
            json!({ "broadcaster_user_id": "1001", "type": "live", "started_at": "2026-12-09T20:00:00Z" }),
        ))
        .unwrap();
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.live == Some(true)
    })
    .await;
    assert_eq!(
        snapshot.sources[0].fields.started_at.as_deref(),
        Some("2026-12-09T20:00:00Z")
    );
    assert_eq!(snapshot.sources[0].fields.viewers, None);
    assert_eq!(
        core.broadcasts_within(id, Duration::from_millis(300)).await,
        vec![true],
        "one start for broadcast B"
    );

    // Get Streams drops A and does not list B yet.
    standin.edit_answers(|answers| answers.stream = Value::Null);
    let subscription = core.poll_now(&standin, subscription).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let fields = core.handle.stream_snapshot().await.unwrap().sources[0]
        .fields
        .clone();
    assert_eq!(fields.live, Some(true));
    assert_eq!(fields.started_at.as_deref(), Some("2026-12-09T20:00:00Z"));
    assert_eq!(fields.viewers, None);
    assert_eq!(
        core.broadcasts_within(id, Duration::from_millis(300)).await,
        Vec::<bool>::new(),
        "the gap poll changed the broadcast state"
    );

    // Get Streams lists B: the count appears, no second start.
    standin.edit_answers(|answers| answers.stream = live_stream("2026-12-09T20:00:00Z", 7));
    let mut subscription = core.poll_now(&standin, subscription).await;
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources[0].fields.viewers == Some(7)
    })
    .await;
    assert_eq!(snapshot.sources[0].fields.live, Some(true));
    assert_eq!(
        snapshot.sources[0].fields.started_at.as_deref(),
        Some("2026-12-09T20:00:00Z")
    );
    assert_eq!(
        core.broadcasts_within(id, Duration::from_millis(300)).await,
        Vec::<bool>::new(),
        "the listing changed the broadcast state"
    );
    assert_no_token_in_logs();
}

/// A poll whose channel read started before an edit and answers after it
/// with the old title never replaces the title Twitch confirmed.
#[tokio::test]
async fn a_poll_read_from_before_an_edit_keeps_the_confirmed_title() {
    logs();
    let standin = Standin::start(Answers {
        tokens: main_account(),
        users: case_users("affiliate"),
        channel: json!({ "title": "Channel title", "game_id": "1", "game_name": "Old game" }),
        channel_delay: Duration::from_millis(800),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-stream-edit-race", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    let _subscription = core.handle.subscribe_stream();
    // The poll's channel read holds "Channel title"; the edit's own read
    // answers at once.
    tokio::time::timeout(WAIT, async {
        while helix_reads(&standin, "/helix/channels") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no poll");
    standin.edit_answers(|answers| answers.channel_delay = Duration::ZERO);
    core.handle
        .stream_edit(
            id,
            StreamEdit {
                title: Some("New title".into()),
                category: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // The held read answers with the old title.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let fields = core.handle.stream_snapshot().await.unwrap().sources[0]
        .fields
        .clone();
    assert_eq!(fields.title.as_deref(), Some("New title"));
    assert_eq!(fields.category.as_deref(), Some("Old game"));
}

/// The channel owner without the edit scope reads the state but edits
/// nothing: the fields are read-only and an edit sends no request.
#[tokio::test]
async fn a_source_without_the_edit_scope_is_read_only() {
    logs();
    let mut tokens = main_account();
    let scopes = tokens.get_mut(MAIN_TOKEN).unwrap()["scopes"]
        .as_array_mut()
        .unwrap();
    scopes.retain(|scope| scope != "channel:manage:broadcast");
    let standin = Standin::start(Answers {
        tokens,
        users: case_users("affiliate"),
        stream: live_stream("2026-12-09T18:00:00Z", 5),
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-stream-read-only", &standin, Some(MAIN_TOKEN));
    let id = core.start_source().await;
    let mut subscription = core.handle.subscribe_stream();
    let snapshot = Core::snapshot_where(&mut subscription, |s| {
        s.sources.iter().any(|s| s.fields.viewers == Some(5))
    })
    .await;
    assert!(snapshot.sources[0].stream.edit.is_empty());
    assert_eq!(snapshot.viewers_total, 5);
    let error = core
        .handle
        .stream_edit(
            id,
            StreamEdit {
                title: Some("New title".into()),
                category: None,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::StreamEditRefused);
    assert!(standin.requests().iter().all(|r| r.method != "PATCH"));
}

/// A guest source reads no stream state: its fields stay unavailable, the
/// total is partial and no HTTP request goes out.
#[cfg(feature = "dev-read-other-channel")]
#[tokio::test]
async fn a_guest_source_reads_no_stream_state() {
    logs();
    let standin = Standin::start(Answers::default()).await;
    let mut core = Core::start("twitch-stream-guest", &standin, None);
    let _id = core.start_source().await;
    let _subscription = core.handle.subscribe_stream();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let snapshot = core.handle.stream_snapshot().await.unwrap();
    assert_eq!(snapshot.sources[0].fields, StreamFields::default());
    assert!(snapshot.sources[0].stream.edit.is_empty());
    assert!(snapshot.partial);
    assert!(
        standin.requests().is_empty(),
        "a guest makes no HTTP request"
    );
}

#[cfg(not(feature = "dev-read-other-channel"))]
#[tokio::test]
async fn no_main_token_stops_before_a_network_connection() {
    let mut standin = Standin::start(Answers::default()).await;
    let mut source = Running::start("twitch-standin-no-main", &standin, None);
    match source.next().await {
        SourceSignal::Failed(error) => assert_eq!(error.code, CoreErrorCode::SessionMissing),
        other => panic!("expected session_missing, got {other:?}"),
    }
    assert!(standin.requests().is_empty());
    assert_eq!(
        standin
            .heard_within("CAP REQ", Duration::from_millis(100))
            .await,
        0
    );
}

#[cfg(not(feature = "dev-read-other-channel"))]
#[tokio::test]
async fn a_saved_source_binds_only_the_signed_in_channel() {
    for (profile, input) in [
        ("twitch-binding-empty", ""),
        ("twitch-binding-own", "test_channel"),
        ("twitch-binding-other", "other_channel"),
    ] {
        const BOT_TOKEN: &str = "standin-binding-bot-token";
        let mut tokens = main_account();
        tokens.insert(
            BOT_TOKEN.into(),
            json!({
                "client_id": "client-one", "login": "test_bot", "user_id": "1002",
                "scopes": ["user:write:chat", "user:bot"]
            }),
        );
        let mut standin = Standin::start(Answers {
            tokens,
            users: case_users("affiliate"),
            ..Answers::default()
        })
        .await;
        let mut core = Core::start(profile, &standin, Some(MAIN_TOKEN));
        core.kit
            .credentials
            .set_api_token(
                "twitch",
                AccountRole::Bot,
                &ApiToken {
                    access_token: BOT_TOKEN.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let id = core
            .handle
            .source_add("twitch", SourceMode::Api, input, true, true)
            .await
            .unwrap();
        let duplicate = core
            .handle
            .source_add("twitch", SourceMode::Api, "other_channel", true, true)
            .await
            .unwrap_err();
        assert_eq!(duplicate.code, CoreErrorCode::SourceExists);
        core.handle.source_restart(id).await.unwrap();
        core.wait_for(id, &SourceState::Connected).await;
        assert_eq!(standin.heard("JOIN").await, "JOIN #test_channel");
        assert_eq!(
            core.handle.sources().await.unwrap()[0].input.value(),
            "test_channel"
        );
        let saved =
            std::fs::read_to_string(core.profile.join(gdv_core::runner::SOURCES_FILE)).unwrap();
        assert!(saved.contains("test_channel"));
        assert!(!saved.contains("other_channel"));
        standin.say(&privmsg(1, "signed-in channel"));
        assert_eq!(
            core.published_within(Duration::from_millis(500)).await,
            ["signed-in channel"]
        );
        let replies = core
            .handle
            .send_to_channels(&[id], "reply", Some("msg-one".into()))
            .await;
        assert!(replies[0].1.is_ok());
        core.handle.send_text(id, "bot reply", true).await.unwrap();
        let requests = standin.requests();
        assert!(requests.iter().any(|r| r.path == "/helix/users?id=1001"));
        assert!(!requests.iter().any(|r| r.path.contains("other_channel")));
        assert!(requests.iter().any(|r| r.path == "/helix/chat/messages"
            && r.body["broadcaster_id"] == "1001"
            && r.body["sender_id"] == "1001"
            && r.body["reply_parent_message_id"] == "msg-one"));
        assert!(requests.iter().any(|r| r.path == "/helix/chat/messages"
            && r.body["broadcaster_id"] == "1001"
            && r.body["sender_id"] == "1002"
            && r.body.get("reply_parent_message_id").is_none()));
        core.handle.shutdown().await.unwrap();
    }
}

#[cfg(feature = "dev-read-other-channel")]
#[tokio::test]
async fn a_development_source_reads_another_channel_without_writes() {
    let mut users = case_users("affiliate");
    users.insert(
        "other_channel".into(),
        json!({
            "id": "1003", "login": "other_channel", "broadcaster_type": "affiliate"
        }),
    );
    let mut standin = Standin::start(Answers {
        tokens: main_account(),
        users,
        ..Answers::default()
    })
    .await;
    let mut core = Core::start("twitch-standin-other", &standin, Some(MAIN_TOKEN));
    let id = core
        .handle
        .source_add("twitch", SourceMode::Api, "other_channel", true, true)
        .await
        .unwrap();
    core.handle.source_restart(id).await.unwrap();
    core.wait_for(id, &SourceState::Connected).await;
    assert_eq!(standin.heard("JOIN").await, "JOIN #other_channel");
    assert_eq!(
        core.handle.sources().await.unwrap()[0].input.value(),
        "other_channel"
    );
    standin.say(
        &privmsg(1, "another channel")
            .replace("test_channel", "other_channel")
            .replace("room-id=1001", "room-id=1003"),
    );
    assert_eq!(
        core.published_within(Duration::from_millis(500)).await,
        ["another channel"]
    );
    for bot in [false, true] {
        let error = core.handle.send_text(id, "reply", bot).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::ChannelMismatch);
    }
    assert!(core.handle.stream_snapshot().await.unwrap().sources[0]
        .stream
        .edit
        .is_empty());
    assert_eq!(standin.chat_sends(), 0);
    core.handle.shutdown().await.unwrap();
}
