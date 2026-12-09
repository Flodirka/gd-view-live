//! A local Twitch stand-in on 127.0.0.1, for the adapter's tests and the
//! fixture host: token validation and Helix over HTTP, the chat over an IRC
//! WebSocket and EventSub over a second WebSocket. It answers with the data
//! it is given; every caller uses synthetic names, ids and tokens. Built only
//! with the `standin` feature.

use crate::helix::Endpoints;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

/// How long a wait of the stand-in lasts before it gives up.
pub const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

pub struct Standin {
    pub endpoints: Endpoints,
    answers: Arc<Mutex<Answers>>,
    requests: Arc<Mutex<Vec<Request>>>,
    /// Lines the chat connection sent, one channel for all connections.
    pub irc_heard: mpsc::UnboundedReceiver<String>,
    /// Lines for the chat connection; `"CLOSE"` closes it.
    pub irc_say: broadcast::Sender<String>,
    /// Frames for the EventSub connection.
    pub events_say: broadcast::Sender<String>,
}

#[derive(Clone)]
pub struct Answers {
    /// Token to its validation answer.
    pub tokens: HashMap<String, Value>,
    /// Login to its Helix user.
    pub users: HashMap<String, Value>,
    pub badges: Value,
    pub subscribe_status: u16,
    /// Time the token validation takes.
    pub validate_delay: Duration,
    /// Time each Helix users read takes.
    pub users_delay: Duration,
    /// Time each Get Channel Information read takes. The answer holds the
    /// channel as it was when the read arrived.
    pub channel_delay: Duration,
    /// The Get Streams entry; `Null` while the channel is offline.
    pub stream: Value,
    /// The Get Channel Information entry. A channel edit changes it.
    pub channel: Value,
    /// The Search Categories list.
    pub categories: Value,
    /// Status of a channel edit; a success applies the edit.
    pub modify_status: u16,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            tokens: HashMap::new(),
            users: HashMap::new(),
            badges: json!({}),
            subscribe_status: 202,
            validate_delay: Duration::ZERO,
            users_delay: Duration::ZERO,
            channel_delay: Duration::ZERO,
            stream: Value::Null,
            channel: json!({ "title": "", "game_id": "", "game_name": "" }),
            categories: json!([]),
            modify_status: 204,
        }
    }
}

impl Standin {
    pub async fn start(answers: Answers) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(answers));
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http.local_addr().unwrap().port();
        {
            let requests = Arc::clone(&requests);
            let answers = Arc::clone(&answers);
            tokio::spawn(async move {
                while let Ok((socket, _)) = http.accept().await {
                    tokio::spawn(serve_http(
                        socket,
                        Arc::clone(&answers),
                        Arc::clone(&requests),
                    ));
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
            answers,
            requests,
            irc_heard,
            irc_say,
            events_say,
        }
    }

    /// Answer the next requests with other data.
    pub fn set_answers(&self, answers: Answers) {
        *self.answers.lock().unwrap() = answers;
    }

    /// Change the next answers in place.
    pub fn edit_answers(&self, edit: impl FnOnce(&mut Answers)) {
        edit(&mut self.answers.lock().unwrap());
    }

    /// Forget the requests seen so far.
    pub fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
    }

    /// Wait for a chat line that starts with `prefix`.
    pub async fn heard(&mut self, prefix: &str) -> String {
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

    pub fn say(&self, line: &str) {
        self.irc_say.send(line.to_string()).unwrap();
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub async fn wait_for_request(&self, method: &str, path: &str, count: usize) {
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

async fn serve_http(
    mut socket: TcpStream,
    shared: Arc<Mutex<Answers>>,
    log: Arc<Mutex<Vec<Request>>>,
) {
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
    let answers = shared.lock().unwrap().clone();
    let delay = if request.path.starts_with("/validate") {
        answers.validate_delay
    } else if request.path.starts_with("/helix/users") {
        answers.users_delay
    } else if request.method == "GET" && request.path.starts_with("/helix/channels") {
        answers.channel_delay
    } else {
        Duration::ZERO
    };
    let (status, answer) = answer(&request, &answers);
    if request.method == "PATCH" && (200..300).contains(&status) {
        apply_edit(&mut shared.lock().unwrap(), &request.body);
    }
    log.lock().unwrap().push(request);
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    // A 204 answer has no body.
    let text = if answer.is_null() {
        String::new()
    } else {
        answer.to_string()
    };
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
        ("POST", "/helix/eventsub/subscriptions") => (answers.subscribe_status, json!({})),
        ("GET", "/helix/streams") => (
            200,
            json!({ "data": if answers.stream.is_null() { vec![] } else { vec![answers.stream.clone()] } }),
        ),
        ("GET", "/helix/channels") => (200, json!({ "data": [answers.channel] })),
        ("GET", "/helix/search/categories") => (200, json!({ "data": answers.categories })),
        ("PATCH", "/helix/channels") => (answers.modify_status, Value::Null),
        ("POST", "/helix/chat/messages") => (
            200,
            json!({ "data": [{ "message_id": "m-1", "is_sent": true }] }),
        ),
        _ => (404, json!({})),
    }
}

/// A channel edit as Twitch applies it: the title, and the category the
/// game id names in the search list.
fn apply_edit(answers: &mut Answers, body: &Value) {
    if let Some(title) = body["title"].as_str() {
        answers.channel["title"] = json!(title);
    }
    if let Some(id) = body["game_id"].as_str() {
        let name = answers.categories.as_array().and_then(|list| {
            list.iter()
                .find(|category| category["id"] == json!(id))
                .map(|category| category["name"].clone())
        });
        answers.channel["game_id"] = json!(id);
        answers.channel["game_name"] = name.unwrap_or(json!(""));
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

impl Standin {
    /// EventSub subscription types asked so far, in order.
    pub fn subscriptions(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter(|r| r.path.starts_with("/helix/eventsub/subscriptions"))
            .map(|r| r.body["type"].as_str().unwrap_or("").to_string())
            .collect()
    }

    /// Wait until the subscription of `kind` was asked.
    pub async fn wait_for_subscription(&self, kind: &str) {
        tokio::time::timeout(WAIT, async {
            while !self.subscriptions().iter().any(|asked| asked == kind) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no subscription {kind}"));
    }

    /// Chat lines heard within `wait` that start with `prefix`.
    pub async fn heard_within(&mut self, prefix: &str, wait: Duration) -> usize {
        let mut count = 0;
        let until = tokio::time::Instant::now() + wait;
        while let Ok(Some(line)) = tokio::time::timeout_at(until, self.irc_heard.recv()).await {
            if line.starts_with(prefix) {
                count += 1;
            }
        }
        count
    }

    pub fn chat_sends(&self) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.path == "/helix/chat/messages")
            .count()
    }
}
