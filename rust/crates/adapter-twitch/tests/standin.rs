//! The adapter against a local Twitch stand-in on 127.0.0.1: Helix and token
//! validation over HTTP, the chat over an IRC WebSocket and EventSub over a
//! second WebSocket. Every case uses synthetic names, ids and tokens.

mod common;

use futures_util::{SinkExt, StreamExt};
use gdv_adapter_twitch::chat::{Chat, ChatSettings, Context};
use gdv_adapter_twitch::helix::Endpoints;
use gdv_adapter_twitch::{irc, Twitch};
use gdv_core::adapter::{AccountRole, Adapter, Engine, SendFlags, Source, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::kit::PayloadTexts;
use gdv_core::{CoreErrorCode, Ingest, Kit, SourceId, SourceSignal, SourceSink};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

const MAIN_TOKEN: &str = "standin-main-token-7f3a";
const WAIT: Duration = Duration::from_secs(5);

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

// The stand-in.

#[derive(Debug, Clone)]
struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

struct Standin {
    endpoints: Endpoints,
    requests: Arc<Mutex<Vec<Request>>>,
    /// Lines the chat connection sent, one channel for all connections.
    irc_heard: mpsc::UnboundedReceiver<String>,
    /// Lines for the chat connection; `"CLOSE"` closes it.
    irc_say: broadcast::Sender<String>,
    /// Frames for the EventSub connection.
    events_say: broadcast::Sender<String>,
}

#[derive(Clone)]
struct Answers {
    /// Token to its validation answer.
    tokens: HashMap<String, Value>,
    /// Login to its Helix user.
    users: HashMap<String, Value>,
    badges: Value,
    subscribe_status: u16,
}

impl Standin {
    async fn start(answers: Answers) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http.local_addr().unwrap().port();
        {
            let requests = Arc::clone(&requests);
            tokio::spawn(async move {
                while let Ok((socket, _)) = http.accept().await {
                    tokio::spawn(serve_http(socket, answers.clone(), Arc::clone(&requests)));
                }
            });
        }
        let (heard_tx, irc_heard) = mpsc::unbounded_channel();
        let (irc_say, _) = broadcast::channel(256);
        let irc = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let irc_port = irc.local_addr().unwrap().port();
        {
            let irc_say = irc_say.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = irc.accept().await {
                    tokio::spawn(serve_irc(socket, heard_tx.clone(), irc_say.subscribe()));
                }
            });
        }
        let (events_say, _) = broadcast::channel(256);
        let events = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let events_port = events.local_addr().unwrap().port();
        {
            let events_say = events_say.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = events.accept().await {
                    tokio::spawn(serve_events(socket, events_say.subscribe()));
                }
            });
        }
        Self {
            endpoints: Endpoints {
                helix: format!("http://127.0.0.1:{http_port}/helix"),
                validate: format!("http://127.0.0.1:{http_port}/validate"),
                irc: format!("ws://127.0.0.1:{irc_port}/"),
                eventsub: format!("ws://127.0.0.1:{events_port}/ws"),
            },
            requests,
            irc_heard,
            irc_say,
            events_say,
        }
    }

    /// Wait for a chat line that starts with `prefix`.
    async fn heard(&mut self, prefix: &str) -> String {
        tokio::time::timeout(WAIT, async {
            loop {
                let line = self.irc_heard.recv().await.unwrap();
                if line.starts_with(prefix) {
                    return line;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the chat connection never sent {prefix}"))
    }

    fn say(&self, line: &str) {
        self.irc_say.send(line.to_string()).unwrap();
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    async fn wait_for_request(&self, method: &str, path: &str, count: usize) {
        tokio::time::timeout(WAIT, async {
            loop {
                let seen = self
                    .requests()
                    .iter()
                    .filter(|r| r.method == method && r.path.starts_with(path))
                    .count();
                if seen >= count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {count} x {method} {path}"));
    }
}

async fn serve_http(mut socket: TcpStream, answers: Answers, log: Arc<Mutex<Vec<Request>>>) {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let head_end = loop {
        let Ok(read) = socket.read(&mut buffer).await else {
            return;
        };
        if read == 0 {
            return;
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&data[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").to_string();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while data.len() < head_end + length {
        let Ok(read) = socket.read(&mut buffer).await else {
            return;
        };
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
    }
    let body = serde_json::from_slice(&data[head_end..]).unwrap_or(Value::Null);
    let request = Request {
        method,
        path,
        headers,
        body,
    };
    let (status, answer) = answer(&request, &answers);
    log.lock().unwrap().push(request);
    let text = answer.to_string();
    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

fn query(path: &str) -> Vec<(String, String)> {
    path.split_once('?')
        .map(|(_, q)| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default()
}

fn answer(request: &Request, answers: &Answers) -> (u16, Value) {
    let path = request.path.as_str();
    let bearer = request
        .headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if path.starts_with("/validate") {
        let token = request
            .headers
            .get("authorization")
            .and_then(|v| v.strip_prefix("OAuth "))
            .unwrap_or("");
        return match answers.tokens.get(token) {
            Some(found) => (200, found.clone()),
            None => (
                401,
                json!({ "status": 401, "message": "invalid access token" }),
            ),
        };
    }
    if !answers.tokens.contains_key(bearer) {
        return (401, json!({ "status": 401 }));
    }
    let route = path.split('?').next().unwrap_or("");
    match (request.method.as_str(), route) {
        ("GET", "/helix/users") => {
            let data: Vec<Value> = query(path)
                .into_iter()
                .filter_map(|(field, key)| {
                    answers
                        .users
                        .values()
                        .find(|user| user[field.as_str()] == json!(key))
                        .cloned()
                })
                .collect();
            (200, json!({ "data": data }))
        }
        ("GET", "/helix/chat/badges/global") => (200, json!({ "data": answers.badges["global"] })),
        ("GET", "/helix/chat/badges") => (200, json!({ "data": answers.badges["channel"] })),
        ("GET", "/helix/moderation/moderators") => (200, json!({ "data": [] })),
        ("GET", "/helix/channels") => (
            200,
            json!({ "data": [{ "broadcaster_type": "affiliate", "partner": false }] }),
        ),
        ("POST", "/helix/eventsub/subscriptions") => (answers.subscribe_status, json!({})),
        ("POST", "/helix/chat/messages") => (
            200,
            json!({ "data": [{ "message_id": "m-1", "is_sent": true }] }),
        ),
        _ => (404, json!({})),
    }
}

async fn serve_irc(
    socket: TcpStream,
    heard: mpsc::UnboundedSender<String>,
    mut say: broadcast::Receiver<String>,
) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let mut nick = String::new();
    loop {
        tokio::select! {
            frame = ws.next() => {
                let Some(Ok(Message::Text(text))) = frame else { return };
                for line in text.as_str().split("\r\n").filter(|l| !l.is_empty()) {
                    let _ = heard.send(line.to_string());
                    let reply = if let Some(name) = line.strip_prefix("NICK ") {
                        nick = name.to_string();
                        format!(":tmi.twitch.tv 001 {nick} :Welcome\r\n:tmi.twitch.tv 376 {nick} :>")
                    } else if let Some(channel) = line.strip_prefix("JOIN ") {
                        format!(":{nick}!{nick}@{nick}.tmi.twitch.tv JOIN {channel}")
                    } else {
                        continue;
                    };
                    if ws.send(Message::text(reply)).await.is_err() {
                        return;
                    }
                }
            }
            line = say.recv() => {
                let Ok(line) = line else { return };
                if line == "CLOSE" {
                    let _ = ws.close(None).await;
                    return;
                }
                if ws.send(Message::text(line)).await.is_err() {
                    return;
                }
            }
        }
    }
}

async fn serve_events(socket: TcpStream, mut say: broadcast::Receiver<String>) {
    let Ok(mut ws) = tokio_tungstenite::accept_async(socket).await else {
        return;
    };
    let welcome = json!({
        "metadata": { "message_id": "w-1", "message_type": "session_welcome" },
        "payload": { "session": { "id": "session-1", "status": "connected", "keepalive_timeout_seconds": 10 } }
    });
    if ws.send(Message::text(welcome.to_string())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            frame = ws.next() => {
                if !matches!(frame, Some(Ok(_))) {
                    return;
                }
            }
            line = say.recv() => {
                let Ok(line) = line else { return };
                if ws.send(Message::text(line)).await.is_err() {
                    return;
                }
            }
        }
    }
}

// The source under test.

struct Running {
    source: Box<dyn Source>,
    signals: mpsc::UnboundedReceiver<Ingest>,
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
        let adapter = Twitch::with_endpoints(kit, standin.endpoints.clone());
        let (tx, signals) = mpsc::unbounded_channel();
        let source = adapter
            .start(
                SourceMode::Api,
                Engine::Api,
                SourceInput::Username("test_channel".into()),
                SourceSink::new(SourceId(71), Engine::Api, tx),
            )
            .unwrap();
        Self {
            source,
            signals,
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
                SourceSignal::Connected => {}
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
#[tokio::test]
async fn a_guest_reads_the_chat_and_reconnects() {
    logs();
    let mut standin = Standin::start(Answers {
        tokens: HashMap::new(),
        users: HashMap::new(),
        badges: json!({}),
        subscribe_status: 202,
    })
    .await;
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

    standin.say("CLOSE");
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
    let standin = Standin::start(Answers {
        tokens: HashMap::new(),
        users: HashMap::new(),
        badges: json!({}),
        subscribe_status: 202,
    })
    .await;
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
