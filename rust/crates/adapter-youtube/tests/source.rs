//! A YouTube source against a local stand-in of the Data API on 127.0.0.1.
//! Every case uses synthetic names, ids and tokens.

use gdv_adapter_youtube::standin::{Answer, Standin};
use gdv_adapter_youtube::{YouTube, WRITE_SCOPE};
use gdv_core::adapter::{AccountRole, Adapter, Engine, SendFlags, Source, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::{
    CoreErrorCode, Ingest, Kit, SourceId, SourceSignal, SourceSink, StreamEdit, StreamVisibility,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;

const TOKEN: &str = "standin-google-token-41c2";
const WAIT: Duration = Duration::from_secs(5);

fn item(id: &str, at: &str, text: &str) -> Value {
    json!({
        "id": id,
        "snippet": { "type": "textMessageEvent", "publishedAt": at, "displayMessage": text,
            "textMessageDetails": { "messageText": text } },
        "authorDetails": { "channelId": "UCviewer", "displayName": "viewer_one",
            "profileImageUrl": "", "isChatOwner": false, "isChatModerator": false, "isChatSponsor": false },
    })
}

struct Running {
    source: Box<dyn Source>,
    signals: mpsc::UnboundedReceiver<Ingest>,
    profile: std::path::PathBuf,
}

impl Running {
    async fn start(name: &str, standin: &Standin, scopes: &[&str], input: SourceInput) -> Self {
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
        let adapter = YouTube::with_endpoints(kit, standin.serve().await);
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
    standin.owner_live();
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
        },
    );
    let mut running = Running::start(
        "order",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("own_channel".into()),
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

/// A chat with no backlog answers with no items first; the messages after
/// that are new.
#[tokio::test]
async fn an_empty_first_answer_ends_the_backlog() {
    let standin = Standin::default();
    standin.owner_live();
    let empty = json!({ "items": [], "nextPageToken": "p1" });
    let live =
        json!({ "items": [item("m1", "2026-01-01T10:01:00Z", "first")], "nextPageToken": "p2" });
    let later =
        json!({ "items": [item("m2", "2026-01-01T10:02:00Z", "second")], "nextPageToken": "p3" });
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![
                format!("[{empty},"),
                format!("{live},"),
                format!("{later}]"),
            ],
        },
    );
    let mut running = Running::start(
        "empty-backlog",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("own_channel".into()),
    )
    .await;
    let mut texts = Vec::new();
    while texts.len() < 2 {
        if let SourceSignal::Payload(payload) = running.signal().await {
            texts.push(payload["chatmessage"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(texts, ["first", "second"]);
}

#[tokio::test]
async fn a_reply_posts_to_the_chat_and_read_only_access_refuses_it() {
    let standin = Standin::default();
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]}]).to_string()],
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
        SourceInput::Username("own_channel".into()),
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
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]}]).to_string()],
        },
    );
    let mut running = Running::start(
        "readonly",
        &standin,
        &["https://www.googleapis.com/auth/youtube.readonly"],
        SourceInput::Username("own_channel".into()),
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
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]}]).to_string()],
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
        SourceInput::Username("own_channel".into()),
    )
    .await;
    running
        .until(|signal| matches!(signal, SourceSignal::Connected))
        .await;
    let fields = running.source.refresh_stream().await.unwrap();
    assert_eq!(fields.live, Some(true));
    assert_eq!(fields.title.as_deref(), Some("Old title"));
    assert_eq!(fields.category.as_deref(), Some("Gaming"));
    assert_eq!(fields.tags, Some(vec!["one".to_owned()]));
    assert_eq!(fields.viewers, Some(12));
    assert_eq!(fields.started_at.as_deref(), Some("2026-01-01T10:00:00Z"));
    assert_eq!(fields.description.as_deref(), Some("keep this"));
    assert_eq!(fields.visibility, Some(StreamVisibility::Unlisted));
    assert_eq!(fields.likes, Some(7));
    assert_eq!(
        running.source.stream_poll_interval(),
        Some(Duration::from_secs(60))
    );
    running
        .source
        .edit_stream(StreamEdit {
            title: Some("New title".into()),
            category: Some("music".into()),
            tags: Some(vec![" a ".into(), "".into(), "b".into()]),
            ..Default::default()
        })
        .await
        .unwrap();
    let put = standin.seen("PUT /videos");
    assert_eq!(
        put[0].body,
        json!({ "id": "video_one_1", "snippet": { "title": "New title", "categoryId": "10",
            "description": "keep this", "tags": ["a", "b"] } })
    );
    assert!(put[0].target.contains("part=snippet"));
    let (_, state) = running
        .until(|signal| matches!(signal, SourceSignal::Stream { .. }))
        .await;
    assert!(matches!(state, SourceSignal::Stream { .. }));

    // Visibility keeps every other writable status field.
    running
        .source
        .edit_stream(StreamEdit {
            visibility: Some(StreamVisibility::Public),
            ..Default::default()
        })
        .await
        .unwrap();
    let put = standin.seen("PUT /videos");
    assert!(put[1].target.contains("part=status"));
    assert_eq!(
        put[1].body,
        json!({ "id": "video_one_1", "status": { "privacyStatus": "public",
            "embeddable": true, "license": "youtube" } })
    );

    // The thumbnail goes to the upload address as the image itself.
    standin.answer(
        "POST /upload/thumbnails/set",
        Answer::Json(200, json!({ "items": [] })),
    );
    running
        .source
        .edit_stream(StreamEdit {
            thumbnail: Some(vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]),
            ..Default::default()
        })
        .await
        .unwrap();
    let upload = standin.seen("POST /upload/thumbnails/set");
    assert!(upload[0].target.contains("videoId=video_one_1"));

    for refused in [
        StreamEdit {
            thumbnail: Some(b"GIF89a".to_vec()),
            ..Default::default()
        },
        StreamEdit {
            labels: Some(vec!["Gambling".into()]),
            ..Default::default()
        },
        StreamEdit {
            category: Some("No such category".into()),
            ..Default::default()
        },
        StreamEdit {
            category: Some(" ".into()),
            ..Default::default()
        },
        StreamEdit {
            tags: Some(vec!["x".repeat(400), "y".repeat(100)]),
            ..Default::default()
        },
    ] {
        let error = running.source.edit_stream(refused).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::StreamEditRefused);
    }

    // A scheduled video stays private: the whole edit is refused before any
    // write, so the title does not change either.
    standin.answer(
        "GET /videos",
        Answer::Json(
            200,
            json!({ "items": [{
                "id": "video_one_1",
                "snippet": { "channelId": "UCown", "title": "Old title", "categoryId": "20" },
                "status": { "privacyStatus": "private", "publishAt": "2027-01-01T10:00:00Z" },
            }] }),
        ),
    );
    running.source.refresh_stream().await.unwrap();
    let error = running
        .source
        .edit_stream(StreamEdit {
            title: Some("Changed".into()),
            visibility: Some(StreamVisibility::Public),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::StreamEditRefused);
    assert_eq!(standin.seen("PUT /videos").len(), 2);
}

#[tokio::test]
async fn a_used_up_quota_is_reported_and_a_chat_end_stops_the_source() {
    let standin = Standin::default();
    standin.owner_live();
    let quota = json!({ "error": { "code": 403, "errors": [{ "reason": "quotaExceeded" }] } });
    standin.answer("GET /liveChat/messages/stream", Answer::Json(403, quota));
    let mut running = Running::start(
        "quota",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("own_channel".into()),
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

    let mut standin = Standin::default();
    standin.hold = false;
    standin.owner_live();
    let ended = json!({ "items": [], "offlineAt": "2026-01-01T11:00:00Z" });
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![format!("[{ended}]")],
        },
    );
    let mut running = Running::start(
        "ended",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("own_channel".into()),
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

/// The source reads the channel the user gave the app access to and saves
/// its name from the API: an empty field or another name is replaced, the
/// same name is kept. No other channel is looked up.
#[cfg(not(feature = "dev-read-other-channel"))]
#[tokio::test]
async fn the_source_takes_its_channel_from_the_sign_in() {
    for (name, field, bound) in [
        ("empty", "", true),
        ("other", "other_channel", true),
        ("same", "own_channel", false),
    ] {
        let standin = Standin::default();
        standin.owner_live();
        standin.answer(
            "GET /liveChat/messages/stream",
            Answer::Stream {
                parts: vec![format!("[{}]", json!({ "items": [] }))],
            },
        );
        let mut running = Running::start(
            name,
            &standin,
            &[WRITE_SCOPE],
            SourceInput::Username(field.into()),
        )
        .await;
        let (before, connected) = running
            .until(|signal| matches!(signal, SourceSignal::Connected | SourceSignal::Failed(_)))
            .await;
        assert!(matches!(connected, SourceSignal::Connected), "{name}");
        let saved: Vec<_> = before
            .iter()
            .filter_map(|signal| match signal {
                SourceSignal::Bound(input) => Some(input.clone()),
                _ => None,
            })
            .collect();
        let expected = if bound {
            vec![SourceInput::Username("own_channel".into())]
        } else {
            Vec::new()
        };
        assert_eq!(saved, expected, "{name}");
        assert!(standin.seen("GET /search").is_empty(), "{name}");
        assert_eq!(standin.seen("GET /channels").len(), 1, "{name}");
    }
}

/// A development build reads another channel's live chat and refuses to
/// send there.
#[cfg(feature = "dev-read-other-channel")]
#[tokio::test]
async fn a_development_build_reads_another_channel_only() {
    let standin = Standin::default();
    standin.owner_live();
    // After the signed-in channel, the other channel's id.
    standin.answer(
        "GET /channels",
        Answer::Json(200, json!({ "items": [{ "id": "UCother" }] })),
    );
    standin.answer(
        "GET /search",
        Answer::Json(
            200,
            json!({ "items": [{ "id": { "videoId": "video_one_1" } }] }),
        ),
    );
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![format!("[{}]", json!({ "items": [] }))],
        },
    );
    let mut running = Running::start(
        "dev-other",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("other_channel".into()),
    )
    .await;
    let (before, connected) = running
        .until(|signal| matches!(signal, SourceSignal::Connected | SourceSignal::Failed(_)))
        .await;
    assert!(matches!(connected, SourceSignal::Connected));
    assert!(!before
        .iter()
        .any(|signal| matches!(signal, SourceSignal::Bound(_))));
    let search = standin.seen("GET /search");
    assert!(search[0].target.contains("channelId=UCother"));
    let error = running
        .source
        .send("hello", SendFlags::default())
        .await
        .unwrap_err();
    assert_eq!(error.code, CoreErrorCode::ChannelMismatch);
    assert!(standin.seen("POST /liveChat/messages").is_empty());
    assert!(running.source.stream_edit_fields().is_empty());
}

#[tokio::test]
async fn a_disappearing_chat_causes_fresh_discovery_without_a_false_connection() {
    let standin = Standin::default();
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![
                json!([{"error":{"code":404,"errors":[{"reason":"liveChatNotFound"}]}}])
                    .to_string(),
            ],
        },
    );
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]}]).to_string()],
        },
    );
    let mut running = Running::start(
        "gone",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (before, _) = running
        .until(|s| matches!(s, SourceSignal::Connected))
        .await;
    assert!(before
        .iter()
        .any(|s| matches!(s, SourceSignal::Lost(e) if e.code == CoreErrorCode::ChatNotReady)));
    assert_eq!(standin.seen("GET /liveBroadcasts").len(), 2);
}

#[tokio::test]
async fn an_offline_start_recovers_and_delivers_a_new_message() {
    let standin = Standin::default();
    standin.answer(
        "GET /channels",
        Answer::Json(
            200,
            json!({ "items": [{ "id": "UCown", "snippet": { "title": "Own", "customUrl": "@own_channel" } }] }),
        ),
    );
    standin.answer(
        "GET /liveBroadcasts",
        Answer::Json(200, json!({ "items": [] })),
    );
    standin.owner_live();
    let live = item("late", "2026-01-01T10:02:00Z", "after start");
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]},{"items":[live]}]).to_string()],
        },
    );
    let mut running = Running::start(
        "offline",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username("own_channel".into()),
    )
    .await;
    let (_, waiting) = running
        .until(|s| matches!(s, SourceSignal::Lost(_) | SourceSignal::Failed(_)))
        .await;
    assert!(
        matches!(waiting, SourceSignal::Lost(error) if error.code == CoreErrorCode::StreamNotLive)
    );
    let (before, received) = running
        .until(|s| matches!(s, SourceSignal::Payload(_)))
        .await;
    assert!(before.iter().any(|s| matches!(s, SourceSignal::Connected)));
    assert!(
        matches!(received, SourceSignal::Payload(item) if item["chatmessage"] == "after start")
    );
    assert_eq!(standin.seen("GET /liveBroadcasts").len(), 2);
}

#[tokio::test]
async fn temporary_setup_failures_and_late_chat_recover_without_a_new_session() {
    for (name, path, answer) in [
        (
            "channel-unavailable",
            "GET /channels",
            Answer::Json(503, json!({})),
        ),
        (
            "broadcast-unavailable",
            "GET /liveBroadcasts",
            Answer::Json(503, json!({})),
        ),
        (
            "video-unavailable",
            "GET /videos",
            Answer::Json(503, json!({})),
        ),
        (
            "waiting-chat",
            "GET /videos",
            Answer::Json(200, json!({"items":[{"snippet":{"channelId":"UCown"}}]})),
        ),
    ] {
        let standin = Standin::default();
        standin.answer(path, answer);
        standin.owner_live();
        standin.answer(
            "GET /liveChat/messages/stream",
            Answer::Stream {
                parts: vec![json!([{"items":[]}]).to_string()],
            },
        );
        let mut running = Running::start(
            name,
            &standin,
            &[WRITE_SCOPE],
            SourceInput::Username(String::new()),
        )
        .await;
        let (before, result) = running
            .until(|s| matches!(s, SourceSignal::Failed(_) | SourceSignal::Connected))
            .await;
        assert!(matches!(result, SourceSignal::Connected), "{name}");
        assert!(
            before.iter().any(|s| matches!(s, SourceSignal::Lost(_))),
            "{name}"
        );
        assert_eq!(standin.seen(path).len(), 2);
    }
}

#[tokio::test]
async fn stopping_cancels_pending_discovery_and_restart_uses_the_current_broadcast() {
    let standin = Standin::default();
    standin.answer(
        "GET /liveBroadcasts",
        Answer::Json(200, json!({"items":[]})),
    );
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]}]).to_string()],
        },
    );
    let start = || {
        Running::start(
            "cancel-discovery",
            &standin,
            &[WRITE_SCOPE],
            SourceInput::Username(String::new()),
        )
    };
    let mut first = start().await;
    first.until(|s| matches!(s, SourceSignal::Lost(_))).await;
    first.source.stop();
    drop(first);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(standin.seen("GET /liveBroadcasts").len(), 1);
    let mut second = start().await;
    second.until(|s| matches!(s, SourceSignal::Connected)).await;
    assert_eq!(standin.seen("GET /channels").len(), 2);
    assert_eq!(standin.seen("GET /liveChat/messages/stream").len(), 1);
}

#[tokio::test]
async fn public_client_callback_refresh_and_reopened_vault_reach_chat() {
    use gdv_core::credentials::{oauth, PublicClient};
    use gdv_core::transport::http::{self, HttpRequest};

    let profile = gdv_core::temp_profile(&format!("youtube-oauth-{}", std::process::id()));
    let standin = Standin::default();
    let endpoints = standin.serve().await;
    standin.answer(
        "POST /token",
        Answer::Json(
            200,
            json!({
                "access_token": "initial", "refresh_token": "renew", "expires_in": 1,
                "scope": WRITE_SCOPE
            }),
        ),
    );
    standin.answer(
        "POST /token",
        Answer::Json(
            200,
            json!({
                "access_token": TOKEN, "expires_in": 3600
            }),
        ),
    );
    let mut kit = Kit::open(&profile);
    kit.credentials
        .set_public_clients(Box::leak(Box::new([PublicClient {
            adapter_id: "youtube",
            client_id: Some("fixture"),
            // The provider's own address stays in place: the exchange and the
            // renewal must both go to the token service.
            token_service: Some(Box::leak(
                format!("{}/token", endpoints.api).into_boxed_str(),
            )),
        }])));
    let signin = YouTube::new(kit.clone()).signin().api.unwrap();
    let client = kit.credentials.oauth_client("youtube").unwrap().unwrap();
    assert!(client.secret().is_none());
    let pending = oauth::begin(signin, client, kit.signin_texts())
        .await
        .unwrap();
    let url = url::Url::parse(&pending.authorize_url).unwrap();
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(url.host_str(), Some("accounts.google.com"));
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["access_type"], "offline");
    assert!(params["scope"]
        .split_whitespace()
        .any(|scope| scope == WRITE_SCOPE));
    let mut callback = url::Url::parse(&params["redirect_uri"]).unwrap();
    assert_eq!(callback.host_str(), Some("127.0.0.1"));
    assert_eq!(callback.path(), "/auth/google");
    callback
        .query_pairs_mut()
        .append_pair("state", &params["state"])
        .append_pair("code", "fixture");
    let request = HttpRequest::get(callback.as_str());
    let (result, page) = tokio::time::timeout(WAIT, async {
        tokio::join!(pending.finish(), http::request(request))
    })
    .await
    .unwrap();
    assert_eq!(page.unwrap().status, 200);
    let role = AccountRole::Main;
    kit.credentials
        .set_api_token("youtube", role, &result.unwrap())
        .unwrap();
    let renewed = kit
        .credentials
        .fresh_api_token("youtube", role, signin)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renewed.access_token, TOKEN);
    assert_eq!(standin.seen("POST /token").len(), 2);
    drop(kit);

    standin.owner_live();
    let message = item("new", "2026-01-01T10:01:00Z", "after refresh");
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{"items":[]},{"items":[message]}]).to_string()],
        },
    );
    let adapter = YouTube::with_endpoints(Kit::open(&profile), endpoints);
    let (tx, signals) = mpsc::unbounded_channel();
    let sink = SourceSink::new(SourceId(8), Engine::Api, 1, tx);
    let source = adapter
        .start(
            SourceMode::Api,
            Engine::Api,
            SourceInput::Username(String::new()),
            sink,
        )
        .unwrap();
    let mut running = Running {
        source,
        signals,
        profile,
    };
    let (before, received) = running
        .until(|s| matches!(s, SourceSignal::Payload(_) | SourceSignal::Failed(_)))
        .await;
    assert!(before.iter().any(|s| matches!(s, SourceSignal::Connected)));
    assert!(matches!(received, SourceSignal::Payload(p) if p["chatmessage"] == "after refresh"));
    assert_eq!(
        standin.seen("GET /liveChat/messages/stream")[0].authorization,
        format!("Bearer {TOKEN}")
    );
}

#[tokio::test]
async fn setup_reports_the_failed_api_step_without_provider_or_user_data() {
    let profile = gdv_core::temp_profile(&format!("youtube-log-{}", std::process::id()));
    gdv_core::logging::init(&profile).unwrap();
    let standin = Standin::default();
    standin.answer(
        "GET /channels",
        Answer::Json(
            200,
            json!({"items":[{"id":"UCprivate","snippet":{"title":"PrivateName"}}]}),
        ),
    );
    standin.answer(
        "GET /liveBroadcasts",
        Answer::Json(
            403,
            json!({"error":{"errors":[{"reason":"secret-reason"}],"message":"private-body"}}),
        ),
    );
    let mut running = Running::start(
        "failed-api",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    running
        .until(|signal| matches!(signal, SourceSignal::Failed(_)))
        .await;
    drop(running);
    // A broadcast exists, but its listing omits the chat. The video details
    // still name it, so the source connects.
    let standin = Standin::default();
    standin.answer(
        "GET /liveBroadcasts",
        Answer::Json(
            200,
            json!({"items":[{"id":"video_one_1","snippet":{"title":"Example"}}]}),
        ),
    );
    standin.owner_live();
    standin.answer(
        "GET /liveChat/messages/stream",
        Answer::Stream {
            parts: vec![json!([{ "items": [] }]).to_string()],
        },
    );
    let mut running = Running::start(
        "no-chat",
        &standin,
        &[WRITE_SCOPE],
        SourceInput::Username(String::new()),
    )
    .await;
    let (_, failed) = running
        .until(|signal| matches!(signal, SourceSignal::Failed(_) | SourceSignal::Connected))
        .await;
    assert!(matches!(failed, SourceSignal::Connected));
    assert_eq!(standin.seen("GET /videos").len(), 1);
    let lines = gdv_core::logging::tail(&profile, 500);
    assert!(lines
        .iter()
        .any(|line| line.message.contains("step=broadcast_no_chat")));
    assert!(lines
        .iter()
        .any(|line| line.message.contains("step=broadcast")
            && line.message.contains("status=403")
            && line.message.contains("http_status")));
    for line in lines {
        for secret in [
            TOKEN,
            "PrivateName",
            "UCprivate",
            "secret-reason",
            "private-body",
            "http://",
            "viewer_one",
            "video_one_1",
            "chat_one",
        ] {
            assert!(!line.message.contains(secret));
        }
    }
    let _ = std::fs::remove_dir_all(&profile);
}

#[tokio::test]
async fn a_failed_stream_falls_back_to_polling_at_the_asked_interval() {
    let standin = Standin::default();
    standin.owner_live();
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
        SourceInput::Username("own_channel".into()),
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
