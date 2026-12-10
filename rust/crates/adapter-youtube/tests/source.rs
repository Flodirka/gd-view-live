//! A YouTube source against a local stand-in of the Data API on 127.0.0.1.
//! Every case uses synthetic names, ids and tokens.

use gdv_adapter_youtube::api::Endpoints;
use gdv_adapter_youtube::{YouTube, WRITE_SCOPE};
use gdv_core::adapter::{AccountRole, Adapter, Engine, SendFlags, Source, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::{CoreErrorCode, Ingest, Kit, SourceId, SourceSignal, SourceSink, StreamEdit};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const TOKEN: &str = "standin-google-token-41c2";
const WAIT: Duration = Duration::from_secs(5);

/// One stand-in answer.
#[derive(Clone)]
enum Answer {
    Json(u16, Value),
    /// A chunked stream: each part goes out after a short pause; `hold`
    /// keeps the connection open after the last part.
    Stream {
        parts: Vec<String>,
        hold: bool,
    },
}

/// One request the stand-in read.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    target: String,
    body: Value,
    authorization: String,
}

/// Queued answers per method and path.
type Queues = Vec<(String, VecDeque<Answer>)>;

/// The stand-in: queued answers per path; the last one of a path repeats.
#[derive(Clone, Default)]
struct Standin {
    answers: Arc<Mutex<Queues>>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Standin {
    fn answer(&self, method_path: &str, answer: Answer) {
        let mut answers = self.answers.lock().unwrap();
        match answers.iter_mut().find(|(key, _)| key == method_path) {
            Some((_, queue)) => queue.push_back(answer),
            None => answers.push((method_path.to_string(), VecDeque::from([answer]))),
        }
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

    fn seen(&self, method_path: &str) -> Vec<Seen> {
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

    async fn serve(self) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(self.clone().one(socket));
            }
        });
        port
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
                            .map(|v| v.trim().parse::<usize>().unwrap())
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
        let mut request = lines.next().unwrap().split(' ');
        let (method, target) = (
            request.next().unwrap().to_string(),
            request.next().unwrap().to_string(),
        );
        let authorization = lines
            .find_map(|line| line.strip_prefix("authorization: ").map(str::to_string))
            .unwrap_or_default();
        let path = target.split('?').next().unwrap().to_string();
        self.seen.lock().unwrap().push(Seen {
            method: method.clone(),
            target: target.clone(),
            body: serde_json::from_str(&body).unwrap_or(Value::Null),
            authorization,
        });
        match self.next(&format!("{method} {path}")) {
            Answer::Json(status, body) => {
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
            Answer::Stream { parts, hold } => {
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n")
                    .await;
                for part in parts {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let chunk = format!("{:x}\r\n{part}\r\n", part.len());
                    if socket.write_all(chunk.as_bytes()).await.is_err() {
                        return;
                    }
                }
                if hold {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                let _ = socket.write_all(b"0\r\n\r\n").await;
            }
        }
        let _ = socket.shutdown().await;
    }
}

fn item(id: &str, at: &str, text: &str) -> Value {
    json!({
        "id": id,
        "snippet": { "type": "textMessageEvent", "publishedAt": at, "displayMessage": text,
            "textMessageDetails": { "messageText": text } },
        "authorDetails": { "channelId": "UCviewer", "displayName": "viewer_one",
            "profileImageUrl": "", "isChatOwner": false, "isChatModerator": false, "isChatSponsor": false },
    })
}

/// The answers of a signed-in owner with one live broadcast.
fn owner_live(standin: &Standin) {
    standin.answer(
        "GET /channels",
        Answer::Json(
            200,
            json!({ "items": [{ "id": "UCown", "snippet": { "title": "Own Channel" } }] }),
        ),
    );
    standin.answer(
        "GET /liveBroadcasts",
        Answer::Json(
            200,
            json!({ "items": [{ "id": "video_one_1", "snippet": { "liveChatId": "chat_one" } }] }),
        ),
    );
    standin.answer(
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
    standin.answer(
        "GET /videoCategories",
        Answer::Json(
            200,
            json!({ "items": [{ "snippet": { "title": "Gaming" } }] }),
        ),
    );
}

struct Running {
    source: Box<dyn Source>,
    signals: mpsc::UnboundedReceiver<Ingest>,
    profile: std::path::PathBuf,
}

impl Running {
    async fn start(name: &str, standin: &Standin, scopes: &[&str], input: SourceInput) -> Self {
        let port = standin.clone().serve().await;
        let profile = gdv_core::temp_profile(&format!("youtube-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        let kit = Kit::open(&profile);
        let token = ApiToken {
            access_token: TOKEN.into(),
            scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
            ..ApiToken::default()
        };
        kit.credentials
            .set_api_token("youtube", AccountRole::Main, &token)
            .unwrap();
        let adapter = YouTube::with_endpoints(
            kit,
            Endpoints {
                api: format!("http://127.0.0.1:{port}"),
            },
        );
        let (tx, signals) = mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(7), Engine::Api, 1, tx);
        let source = adapter
            .start(SourceMode::Api, Engine::Api, input, sink)
            .unwrap();
        Self {
            source,
            signals,
            profile,
        }
    }

    async fn signal(&mut self) -> SourceSignal {
        tokio::time::timeout(WAIT, self.signals.recv())
            .await
            .expect("a signal comes")
            .expect("the sink is open")
            .signal
    }

    /// Signals until one matches; the ones before it.
    async fn until(
        &mut self,
        done: impl Fn(&SourceSignal) -> bool,
    ) -> (Vec<SourceSignal>, SourceSignal) {
        let mut before = Vec::new();
        loop {
            let signal = self.signal().await;
            if done(&signal) {
                return (before, signal);
            }
            before.push(signal);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.source.stop();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

fn payloads(signals: &[SourceSignal]) -> Vec<Value> {
    signals
        .iter()
        .filter_map(|signal| match signal {
            SourceSignal::Payload(payload) => Some(payload.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn messages_arrive_once_and_in_order_after_the_backlog() {
    let standin = Standin::default();
    owner_live(&standin);
    let backlog =
        json!({ "items": [item("m0", "2026-01-01T10:00:00Z", "old")], "nextPageToken": "p1" });
    let live = json!({ "items": [item("m1", "2026-01-01T10:01:00Z", "first"), item("m2", "2026-01-01T10:01:00Z", "second")], "nextPageToken": "p2" });
    let repeat = json!({ "items": [item("m2", "2026-01-01T10:01:00Z", "second"), item("m3", "2026-01-01T10:02:00Z", "third")], "nextPageToken": "p3" });
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![
                format!("[{backlog},"),
                format!("{live},\n{{\"ite"),
                format!("ms\":[]}},{repeat}"),
            ],
            hold: true,
        },
    );
    let mut running = Running::start(
        "order",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (_, connected) = running
        .until(|signal| matches!(signal, SourceSignal::Connected))
        .await;
    assert!(matches!(connected, SourceSignal::Connected));
    let mut texts = Vec::new();
    while texts.len() < 3 {
        if let SourceSignal::Payload(payload) = running.signal().await {
            texts.push(payload["chatmessage"].as_str().unwrap().to_string());
            assert_eq!(payload["videoid"], json!("video_one_1"));
            assert_eq!(payload["tid"], json!(7));
        }
    }
    assert_eq!(texts, ["first", "second", "third"]);
    let stream = standin.seen("GET /liveChat/messages/stream");
    assert!(stream[0].target.contains("liveChatId=chat_one"));
    assert_eq!(stream[0].authorization, format!("Bearer {TOKEN}"));
    assert_eq!(running.source.posting_account().unwrap().userid, "UCown");
}

#[tokio::test]
async fn a_reply_posts_to_the_chat_and_read_only_access_refuses_it() {
    let standin = Standin::default();
    owner_live(&standin);
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec!["[".into()],
            hold: true,
        },
    );
    standin.answer(
        "POST /liveChat/messages",
        Answer::Json(200, json!({ "id": "sent" })),
    );
    let mut running = Running::start(
        "send",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    running
        .until(|signal| matches!(signal, SourceSignal::Connected))
        .await;
    running
        .source
        .send("hello chat", SendFlags::default())
        .await
        .unwrap();
    let posted = standin.seen("POST /liveChat/messages");
    assert_eq!(posted[0].body["snippet"]["liveChatId"], json!("chat_one"));
    assert_eq!(
        posted[0].body["snippet"]["textMessageDetails"]["messageText"],
        json!("hello chat")
    );
    drop(running);

    let standin = Standin::default();
    owner_live(&standin);
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec!["[".into()],
            hold: true,
        },
    );
    let mut running = Running::start(
        "readonly",
        &standin,
        &["https://www.googleapis.com/auth/youtube.readonly"],
        SourceInput::Username(String::new()),
    )
    .await;
    running
        .until(|signal| matches!(signal, SourceSignal::Connected))
        .await;
    let error = running
        .source
        .send("hello", SendFlags::default())
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::SessionExpired);
    assert_eq!(error.data["missing_scope"], json!(WRITE_SCOPE));
    assert!(running.source.stream_edit_fields().is_empty());
    assert!(standin.seen("POST /liveChat/messages").is_empty());
}

#[tokio::test]
async fn the_stream_state_reads_and_the_title_edit_keeps_other_fields() {
    let standin = Standin::default();
    owner_live(&standin);
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec!["[".into()],
            hold: true,
        },
    );
    standin.answer(
        "PUT /videos",
        Answer::Json(
            200,
            json!({ "id": "video_one_1", "snippet": { "title": "New title" } }),
        ),
    );
    let mut running = Running::start(
        "state",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    running
        .until(|signal| matches!(signal, SourceSignal::Connected))
        .await;
    let fields = running.source.refresh_stream().await.unwrap();
    assert_eq!(fields.live, Some(true));
    assert_eq!(fields.title.as_deref(), Some("Old title"));
    assert_eq!(fields.category.as_deref(), Some("Gaming"));
    assert_eq!(fields.viewers, Some(12));
    assert_eq!(fields.started_at.as_deref(), Some("2026-01-01T10:00:00Z"));
    assert_eq!(
        running.source.stream_poll_interval(),
        Some(Duration::from_secs(60))
    );
    running
        .source
        .edit_stream(StreamEdit {
            title: Some("New title".into()),
            category: None,
        })
        .await
        .unwrap();
    let put = standin.seen("PUT /videos");
    assert_eq!(
        put[0].body,
        json!({ "id": "video_one_1", "snippet": { "title": "New title", "categoryId": "20",
            "description": "keep this", "tags": ["one"] } })
    );
    let (_, state) = running
        .until(|signal| matches!(signal, SourceSignal::Stream { .. }))
        .await;
    assert!(matches!(state, SourceSignal::Stream { .. }));
    let refused = running
        .source
        .edit_stream(StreamEdit {
            title: None,
            category: Some("Music".into()),
        })
        .await
        .unwrap_err();
    assert_eq!(refused.code, CoreErrorCode::StreamEditRefused);
}

#[tokio::test]
async fn a_used_up_quota_is_reported_and_a_chat_end_stops_the_source() {
    let standin = Standin::default();
    owner_live(&standin);
    let quota = json!({ "error": { "code": 403, "errors": [{ "reason": "quotaExceeded" }] } });
    standin.answer("GET /liveChat/messages/stream", Answer::Json(403, quota));
    let mut running = Running::start(
        "quota",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (_, lost) = running
        .until(|signal| matches!(signal, SourceSignal::Lost(_)))
        .await;
    let SourceSignal::Lost(error) = lost else {
        unreachable!()
    };
    assert_eq!(error.code, CoreErrorCode::QuotaExceeded);
    // The source waits for the quota; it does not ask again at once.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(standin.seen("GET /liveChat/messages/stream").len(), 1);
    drop(running);

    let standin = Standin::default();
    owner_live(&standin);
    let ended = json!({ "items": [], "offlineAt": "2026-01-01T11:00:00Z" });
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![format!("[{ended}]")],
            hold: false,
        },
    );
    let mut running = Running::start(
        "ended",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (before, failed) = running
        .until(|signal| matches!(signal, SourceSignal::Failed(_)))
        .await;
    let SourceSignal::Failed(error) = failed else {
        unreachable!()
    };
    assert_eq!(error.code, CoreErrorCode::LiveChatEnded);
    assert!(before.iter().any(
        |signal| matches!(signal, SourceSignal::Stream { fields, .. } if fields.live == Some(false))
    ));
    assert!(payloads(&before).is_empty());
}

#[tokio::test]
async fn a_channel_with_no_broadcast_fails_with_a_code() {
    let standin = Standin::default();
    // The own channel, then no legacy name, then the handle.
    standin.answer(
        "GET /channels",
        Answer::Json(
            200,
            json!({ "items": [{ "id": "UCown", "snippet": { "title": "Own" } }] }),
        ),
    );
    standin.answer("GET /channels", Answer::Json(200, json!({ "items": [] })));
    standin.answer(
        "GET /channels",
        Answer::Json(200, json!({ "items": [{ "id": "UCother" }] })),
    );
    standin.answer("GET /search", Answer::Json(200, json!({ "items": [] })));
    let mut running = Running::start(
        "offline",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("other_channel".into()),
    )
    .await;
    let (_, failed) = running
        .until(|signal| matches!(signal, SourceSignal::Failed(_)))
        .await;
    let SourceSignal::Failed(error) = failed else {
        unreachable!()
    };
    assert_eq!(error.code, CoreErrorCode::StreamNotLive);
    let search = standin.seen("GET /search");
    assert!(
        search[0].target.contains("channelId=UCother")
            && search[0].target.contains("eventType=live")
    );
}

#[tokio::test]
async fn a_failed_stream_falls_back_to_polling_at_the_asked_interval() {
    let standin = Standin::default();
    owner_live(&standin);
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Json(500, json!({ "error": { "code": 500 } })),
    );
    standin.answer("GET /liveChat/messages", Answer::Json(200, json!({ "items": [item("m0", "2026-01-01T10:00:00Z", "old")], "nextPageToken": "p1", "pollingIntervalMillis": 100 })));
    standin.answer("GET /liveChat/messages", Answer::Json(200, json!({ "items": [item("m1", "2026-01-01T10:01:00Z", "polled")], "nextPageToken": "p2", "pollingIntervalMillis": 100 })));
    standin.answer(
        "GET /liveChat/messages",
        Answer::Json(
            200,
            json!({ "items": [], "nextPageToken": "p2", "pollingIntervalMillis": 100 }),
        ),
    );
    let mut running = Running::start(
        "polling",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (_, lost) = running
        .until(|signal| matches!(signal, SourceSignal::Lost(_)))
        .await;
    let SourceSignal::Lost(error) = lost else {
        unreachable!()
    };
    assert_eq!(error.code, CoreErrorCode::HttpStatus);
    let (before, payload) = running
        .until(|signal| matches!(signal, SourceSignal::Payload(_)))
        .await;
    assert!(payloads(&before).is_empty());
    let SourceSignal::Payload(payload) = payload else {
        unreachable!()
    };
    assert_eq!(payload["chatmessage"], json!("polled"));
    let polls = standin.seen("GET /liveChat/messages");
    assert!(polls[1].target.contains("pageToken=p1"));
    // The source keeps polling: the stream waits for the recheck time.
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(standin.seen("GET /liveChat/messages/stream").len(), 1);
}
