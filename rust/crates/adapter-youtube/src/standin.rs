//! A local stand-in of the YouTube Data API on 127.0.0.1, for the adapter's
//! tests and the fixture host. It answers each "METHOD /path" from a queue;
//! the last answer of a path repeats. Every name, id and token is synthetic.

use crate::api::Endpoints;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

/// One stand-in answer.
#[derive(Clone)]
pub enum Answer {
    Json(u16, Value),
    /// A 200 answer with a text body.
    Text(String),
    /// A chunked stream: each part goes out after a short pause.
    Stream {
        parts: Vec<String>,
    },
    /// A chunked stream that stays open: an array of the answers given to
    /// `Standin::push` while it is open.
    Live,
}

/// One request the stand-in read.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub target: String,
    pub body: Value,
    pub authorization: String,
}

/// Queued answers per method and path.
type Queues = Vec<(String, VecDeque<Answer>)>;

#[derive(Clone)]
pub struct Standin {
    answers: Arc<Mutex<Queues>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    live: broadcast::Sender<String>,
    /// Keep a `Stream` connection open after its last part.
    pub hold: bool,
}

impl Default for Standin {
    fn default() -> Self {
        Self {
            answers: Arc::default(),
            seen: Arc::default(),
            live: broadcast::channel(256).0,
            hold: true,
        }
    }
}

impl Standin {
    pub fn answer(&self, method_path: &str, answer: Answer) {
        let mut answers = self.answers.lock().unwrap();
        match answers.iter_mut().find(|(key, _)| key == method_path) {
            Some((_, queue)) => queue.push_back(answer),
            None => answers.push((method_path.to_string(), VecDeque::from([answer]))),
        }
    }

    /// Drop every queued answer and every request seen.
    pub fn reset(&self) {
        self.answers.lock().unwrap().clear();
        self.seen.lock().unwrap().clear();
    }

    /// Send one chat answer to every open `Live` stream.
    pub fn push(&self, answer: &Value) {
        let _ = self.live.send(answer.to_string());
    }

    fn next(&self, method_path: &str) -> Answer {
        let mut answers = self.answers.lock().unwrap();
        match answers.iter_mut().find(|(key, _)| key == method_path) {
            Some((_, queue)) if queue.len() > 1 => queue.pop_front().unwrap(),
            Some((_, queue)) => queue.front().cloned().unwrap(),
            None => Answer::Json(
                404,
                json!({ "error": { "code": 404, "errors": [{ "reason": "notFound" }] } }),
            ),
        }
    }

    /// The requests to one "METHOD /path", oldest first.
    pub fn seen(&self, method_path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| {
                format!("{} {}", seen.method, seen.target.split('?').next().unwrap()) == method_path
            })
            .cloned()
            .collect()
    }

    /// Listen on a free port; the endpoints that reach it.
    pub async fn serve(&self) -> Endpoints {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let standin = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(standin.clone().one(socket));
            }
        });
        Endpoints {
            api: format!("http://127.0.0.1:{port}"),
            stickers: format!("http://127.0.0.1:{port}/stickers.csv"),
        }
    }

    /// The answers of a signed-in owner with one live broadcast,
    /// `video_one_1` with the chat `chat_one`.
    pub fn owner_live(&self) {
        self.answer(
            "GET /channels",
            Answer::Json(
                200,
                json!({ "items": [{ "id": "UCown", "snippet": { "title": "Own Channel" } }] }),
            ),
        );
        self.answer(
            "GET /liveBroadcasts",
            Answer::Json(
                200,
                json!({ "items": [{ "id": "video_one_1", "snippet": { "liveChatId": "chat_one" } }] }),
            ),
        );
        self.answer(
            "GET /videos",
            Answer::Json(
                200,
                json!({ "items": [{
                    "id": "video_one_1",
                    "snippet": { "channelId": "UCown", "title": "Old title", "categoryId": "20",
                        "description": "keep this", "tags": ["one"], "channelTitle": "Own Channel" },
                    "liveStreamingDetails": { "activeLiveChatId": "chat_one",
                        "actualStartTime": "2026-01-01T10:00:00Z", "concurrentViewers": "12" },
                }] }),
            ),
        );
        self.answer(
            "GET /videoCategories",
            Answer::Json(
                200,
                json!({ "items": [{ "snippet": { "title": "Gaming" } }] }),
            ),
        );
    }

    async fn one(self, mut socket: TcpStream) {
        let mut raw = Vec::new();
        let mut buffer = [0u8; 8192];
        let (head, body) = loop {
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                return;
            }
            raw.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if raw.len() >= end + 4 + length {
                    break (
                        text[..end].to_string(),
                        text[end + 4..end + 4 + length].to_string(),
                    );
                }
            }
        };
        let mut lines = head.lines();
        let mut request = lines.next().unwrap_or_default().split(' ');
        let (method, target) = (
            request.next().unwrap_or_default().to_string(),
            request.next().unwrap_or_default().to_string(),
        );
        let authorization = lines
            .find_map(|line| line.strip_prefix("authorization: ").map(str::to_string))
            .unwrap_or_default();
        let path = target.split('?').next().unwrap_or_default().to_string();
        // Subscribe before the request shows as seen, so a push after that
        // reaches this stream.
        let mut live = self.live.subscribe();
        self.seen.lock().unwrap().push(Seen {
            method: method.clone(),
            target: target.clone(),
            body: serde_json::from_str(&body).unwrap_or(Value::Null),
            authorization,
        });
        const CHUNKED: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
        let chunk = |part: &str| format!("{:x}\r\n{part}\r\n", part.len());
        match self.next(&format!("{method} {path}")) {
            Answer::Json(status, body) => {
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
            Answer::Text(body) => {
                let answer = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/csv\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
            Answer::Stream { parts } => {
                let _ = socket.write_all(CHUNKED).await;
                for part in parts {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    if socket.write_all(chunk(&part).as_bytes()).await.is_err() {
                        return;
                    }
                }
                if self.hold {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                let _ = socket.write_all(b"0\r\n\r\n").await;
            }
            Answer::Live => {
                let _ = socket.write_all(CHUNKED).await;
                let mut first = true;
                while let Ok(answer) = live.recv().await {
                    let part = format!("{}{answer}", if first { "[" } else { "," });
                    first = false;
                    if socket.write_all(chunk(&part).as_bytes()).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = socket.shutdown().await;
    }
}
