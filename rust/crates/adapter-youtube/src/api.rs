//! The YouTube Data API v3 calls the adapter makes, on the kit's HTTP
//! client. Every failure is a code: the reason Google names in its error
//! answer picks it.

use crate::WRITE_SCOPE;
use gdv_core::transport::http::{self, HttpRequest, HttpResponse, HttpStream};
use gdv_core::{CoreError, CoreErrorCode};
use serde_json::{json, Map, Value};

/// The API address. Tests point it at a local server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub api: String,
    /// The media upload address (`thumbnails.set`).
    pub upload: String,
    /// Google's Super Sticker list (`stickers::LIST_URL`).
    pub stickers: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            api: "https://www.googleapis.com/youtube/v3".into(),
            upload: "https://www.googleapis.com/upload/youtube/v3".into(),
            stickers: crate::stickers::LIST_URL.into(),
        }
    }
}

/// Items one chat read asks for (`LIVE_CHAT_MAX_RESULTS`,
/// `app/sources/websocket/youtube.html` 706).
const PAGE_SIZE: &str = "500";
const CHAT_PARTS: &str = "id,snippet,authorDetails";

/// The reason in a Google error answer (`error.errors[0].reason`, else the
/// first `error.details[].reason`).
fn reason_of(body: &Value) -> String {
    let error = match body {
        Value::Array(items) => items.iter().find_map(|item| item.get("error")),
        _ => body.get("error"),
    };
    let Some(error) = error else {
        return String::new();
    };
    error
        .pointer("/errors/0/reason")
        .or_else(|| {
            error
                .get("details")
                .and_then(Value::as_array)
                .and_then(|details| details.iter().find_map(|detail| detail.get("reason")))
        })
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The code of a Google error: the reason first, then the status.
pub fn error_of(status: u16, body: &Value) -> CoreError {
    let reason = reason_of(body);
    let code = match reason.as_str() {
        "quotaExceeded" | "dailyLimitExceeded" => CoreErrorCode::QuotaExceeded,
        "rateLimitExceeded" | "userRateLimitExceeded" => CoreErrorCode::RateLimited,
        "liveChatEnded" => CoreErrorCode::LiveChatEnded,
        "liveChatNotFound" | "liveChatDisabled" => CoreErrorCode::StreamNotLive,
        "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT" => {
            return CoreError::with_data(
                CoreErrorCode::SessionExpired,
                json!({ "status": status, "reason": reason, "missing_scope": WRITE_SCOPE }),
            );
        }
        _ => match status {
            401 => CoreErrorCode::SessionExpired,
            429 => CoreErrorCode::RateLimited,
            _ => CoreErrorCode::HttpStatus,
        },
    };
    CoreError::with_data(code, json!({ "status": status, "reason": reason }))
}

fn checked(response: HttpResponse) -> Result<Value, CoreError> {
    let body = response.json().unwrap_or(Value::Null);
    if (200..300).contains(&response.status) {
        return Ok(body);
    }
    Err(error_of(response.status, &body))
}

/// The first item of a list answer.
fn first(answer: Value) -> Option<Value> {
    answer
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.first().cloned())
}

/// `snake_case` keys to `camelCase`, as the 0.2.7 page reads the stream
/// answer (`normalizeYouTubeApiKeys`, `youtube.html` 3752-3768).
pub fn camel_keys(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(camel_keys).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let mut camel = String::with_capacity(key.len());
                    let mut upper = false;
                    for c in key.chars() {
                        match (c, upper) {
                            ('_', _) => upper = true,
                            (c, true) if c.is_ascii_lowercase() => {
                                camel.push(c.to_ascii_uppercase());
                                upper = false;
                            }
                            (c, true) => {
                                camel.push('_');
                                camel.push(c);
                                upper = false;
                            }
                            (c, false) => camel.push(c),
                        }
                    }
                    if upper {
                        camel.push('_');
                    }
                    (camel, camel_keys(value))
                })
                .collect::<Map<_, _>>(),
        ),
        other => other,
    }
}

/// The signed-in account's channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnChannel {
    pub id: String,
    pub title: String,
    /// The handle without `@`; empty when the channel has none.
    pub handle: String,
}

impl OwnChannel {
    /// The name the source saves: the handle, else the `UC…` id.
    pub fn name(&self) -> String {
        if self.handle.is_empty() {
            self.id.clone()
        } else {
            self.handle.clone()
        }
    }

    /// The saved field names this channel: its `UC…` id, or its handle in
    /// any case.
    #[cfg(feature = "dev-read-other-channel")]
    pub fn is(&self, name: &str) -> bool {
        name == self.id || (!self.handle.is_empty() && name.eq_ignore_ascii_case(&self.handle))
    }
}

/// The API with one access token.
#[derive(Clone)]
pub struct Api {
    pub endpoints: Endpoints,
    pub token: String,
}

impl Api {
    fn address(&self, path: &str, params: &[(&str, &str)]) -> String {
        let mut url = format!("{}/{path}", self.endpoints.api.trim_end_matches('/'));
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(params)
            .finish();
        if !query.is_empty() {
            url.push('?');
            url.push_str(&query);
        }
        url
    }

    async fn get(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, CoreError> {
        let request = HttpRequest::get(&self.address(path, params)).bearer(&self.token);
        checked(http::request(request).await?)
    }

    async fn send(
        &self,
        method: &'static str,
        path: &str,
        params: &[(&str, &str)],
        body: &Value,
    ) -> Result<Value, CoreError> {
        let request =
            HttpRequest::json(method, &self.address(path, params), body).bearer(&self.token);
        checked(http::request(request).await?)
    }

    /// The channel of the signed-in account, the one the user gave the
    /// app access to (`channels.list mine`, 1 unit).
    pub async fn own_channel(&self) -> Result<Option<OwnChannel>, CoreError> {
        let answer = self
            .get("channels", &[("part", "snippet"), ("mine", "true")])
            .await?;
        Ok(first(answer).and_then(|item| {
            let text = |pointer: &str| {
                item.pointer(pointer)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            Some(OwnChannel {
                id: item.get("id")?.as_str()?.to_string(),
                title: text("/snippet/title"),
                handle: text("/snippet/customUrl")
                    .trim_start_matches('@')
                    .to_string(),
            })
        }))
    }

    /// Some broadcasts omit the chat in the listing. Verify candidates against video details.
    pub async fn own_live_videos(
        &self,
        sink: &gdv_core::SourceSink,
    ) -> Result<Vec<String>, CoreError> {
        let answer = self
            .get(
                "liveBroadcasts",
                &[
                    ("part", "id,snippet"),
                    ("broadcastStatus", "active"),
                    ("broadcastType", "all"),
                    ("maxResults", "50"),
                ],
            )
            .await?;
        let Some(items) = answer.get("items").and_then(Value::as_array) else {
            sink.progress("broadcast_invalid");
            return Ok(Vec::new());
        };
        if items.is_empty() {
            sink.progress("broadcast_empty");
        } else if items
            .iter()
            .all(|item| item.pointer("/snippet/liveChatId").is_none())
        {
            sink.progress("broadcast_no_chat");
        }
        Ok(ordered_broadcasts(items))
    }

    /// A channel id from an id, a handle or a legacy name, in the order of
    /// 0.2.7 (`getChannelInfo`, `youtube.html` 5829-5917): id, legacy name,
    /// handle, then a search (100 units) as the last try.
    #[cfg(feature = "dev-read-other-channel")]
    pub async fn channel_id(&self, name: &str) -> Result<Option<String>, CoreError> {
        let id_of = |answer: Value| {
            first(answer).and_then(|item| item.get("id")?.as_str().map(str::to_string))
        };
        if name.starts_with("UC") {
            return Ok(id_of(
                self.get("channels", &[("part", "id"), ("id", name)])
                    .await?,
            ));
        }
        let handle = format!("@{name}");
        for (key, value) in [("forUsername", name), ("forHandle", handle.as_str())] {
            if let Some(id) = id_of(
                self.get("channels", &[("part", "id"), (key, value)])
                    .await?,
            ) {
                return Ok(Some(id));
            }
        }
        let answer = self
            .get(
                "search",
                &[
                    ("part", "snippet"),
                    ("q", name),
                    ("type", "channel"),
                    ("maxResults", "1"),
                ],
            )
            .await?;
        Ok(first(answer)
            .and_then(|item| item.pointer("/id/channelId")?.as_str().map(str::to_string)))
    }

    /// The live video of another channel (`search.list eventType=live`,
    /// 100 units; `getLiveStreamInfo`, `youtube.html` 5918-5939).
    #[cfg(feature = "dev-read-other-channel")]
    pub async fn live_video_of(&self, channel_id: &str) -> Result<Option<String>, CoreError> {
        let answer = self
            .get(
                "search",
                &[
                    ("part", "id"),
                    ("channelId", channel_id),
                    ("eventType", "live"),
                    ("type", "video"),
                    ("maxResults", "1"),
                ],
            )
            .await?;
        Ok(
            first(answer)
                .and_then(|item| item.pointer("/id/videoId")?.as_str().map(str::to_string)),
        )
    }

    /// One video with its snippet, live details, status and counts
    /// (`videos.list`, 1 unit for any parts).
    pub async fn video(&self, video_id: &str) -> Result<Option<Value>, CoreError> {
        let answer = self
            .get(
                "videos",
                &[
                    ("part", "snippet,liveStreamingDetails,status,statistics"),
                    ("id", video_id),
                ],
            )
            .await?;
        Ok(first(answer))
    }

    /// One page of chat (`liveChatMessages.list`).
    pub async fn chat_page(&self, chat_id: &str, page: Option<&str>) -> Result<Value, CoreError> {
        let mut params = vec![
            ("liveChatId", chat_id),
            ("part", CHAT_PARTS),
            ("maxResults", PAGE_SIZE),
            ("profileImageSize", "88"),
        ];
        if let Some(page) = page {
            params.push(("pageToken", page));
        }
        self.get("liveChat/messages", &params).await
    }

    /// Open the chat stream (`liveChatMessages.streamList`; the HTTP path is
    /// `/liveChat/messages/stream`, `youtube.html` 3780-3791). An error
    /// answer comes back as its code.
    pub async fn chat_stream(
        &self,
        chat_id: &str,
        page: Option<&str>,
    ) -> Result<HttpStream, CoreError> {
        let mut params = vec![
            ("liveChatId", chat_id),
            ("part", CHAT_PARTS),
            ("maxResults", PAGE_SIZE),
            ("profileImageSize", "88"),
        ];
        if let Some(page) = page {
            params.push(("pageToken", page));
        }
        let request = HttpRequest::get(&self.address("liveChat/messages/stream", &params))
            .bearer(&self.token);
        let stream = http::stream(request).await?;
        if (200..300).contains(&stream.status) {
            return Ok(stream);
        }
        Err(checked(stream.rest().await?)
            .err()
            .unwrap_or_else(|| CoreError::new(CoreErrorCode::ProtocolError)))
    }

    /// Post a text message (`liveChatMessages.insert`).
    pub async fn insert(&self, chat_id: &str, text: &str) -> Result<(), CoreError> {
        let body = json!({
            "snippet": {
                "liveChatId": chat_id,
                "type": "textMessageEvent",
                "textMessageDetails": { "messageText": text },
            }
        });
        self.send("POST", "liveChat/messages", &[("part", "snippet")], &body)
            .await
            .map(|_| ())
    }

    /// The name of a video category (`videoCategories.list`, 1 unit).
    pub async fn category_name(&self, id: &str) -> Result<Option<String>, CoreError> {
        let answer = self
            .get("videoCategories", &[("part", "snippet"), ("id", id)])
            .await?;
        Ok(first(answer)
            .and_then(|item| item.pointer("/snippet/title")?.as_str().map(str::to_string)))
    }

    /// The id of the assignable video category with this name, case
    /// ignored, else the first that contains it (`resolveVideoCategoryId`,
    /// `youtube.html` 6274; `videoCategories.list`, 1 unit). A number is an id
    /// already.
    pub async fn category_id(&self, name: &str) -> Result<Option<String>, CoreError> {
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(Some(name.to_string()));
        }
        let answer = self
            .get(
                "videoCategories",
                &[("part", "snippet"), ("regionCode", "US")],
            )
            .await?;
        let items = answer["items"].as_array().cloned().unwrap_or_default();
        let name = name.to_lowercase();
        let title = |item: &Value| {
            item.pointer("/snippet/title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_lowercase()
        };
        let assignable: Vec<_> = items
            .iter()
            .filter(|item| item.pointer("/snippet/assignable") != Some(&Value::Bool(false)))
            .collect();
        Ok(assignable
            .iter()
            .find(|item| title(item) == name)
            .or_else(|| assignable.iter().find(|item| title(item).contains(&name)))
            .and_then(|item| item["id"].as_str())
            .map(str::to_string))
    }

    /// Write a video's snippet (`videos.update part=snippet`, 50 units). The
    /// answer is the stored video.
    pub async fn update_snippet(&self, video_id: &str, snippet: Value) -> Result<Value, CoreError> {
        let body = json!({ "id": video_id, "snippet": snippet });
        self.send("PUT", "videos", &[("part", "snippet")], &body)
            .await
    }

    /// Write a video's status (`videos.update part=status`, 50 units). The
    /// answer is the stored video.
    pub async fn update_status(&self, video_id: &str, status: Value) -> Result<Value, CoreError> {
        let body = json!({ "id": video_id, "status": status });
        self.send("PUT", "videos", &[("part", "status")], &body)
            .await
    }

    /// Upload a JPEG or PNG as the video's thumbnail (`thumbnails.set`, 50
    /// units).
    pub async fn set_thumbnail(
        &self,
        video_id: &str,
        image: Vec<u8>,
        mime: &str,
    ) -> Result<Value, CoreError> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("videoId", video_id), ("uploadType", "media")])
            .finish();
        let address = format!(
            "{}/thumbnails/set?{query}",
            self.endpoints.upload.trim_end_matches('/')
        );
        let request = HttpRequest {
            method: "POST",
            url: address,
            headers: vec![("content-type".into(), mime.into())],
            body: image,
        }
        .bearer(&self.token);
        checked(http::request(request).await?)
    }
}

// API result order can change. Prefer an advertised chat, then the newest start.
fn ordered_broadcasts(items: &[Value]) -> Vec<String> {
    let mut ranked: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str().filter(|id| !id.is_empty())?;
            let snippet = &item["snippet"];
            let chat = snippet["liveChatId"]
                .as_str()
                .is_some_and(|id| !id.is_empty());
            let started = snippet["actualStartTime"].as_str().unwrap_or_default();
            Some((!chat, std::cmp::Reverse(started), id))
        })
        .collect();
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, _, id)| id.to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_broadcast_order_is_stable() {
        let mut items = [
            json!({"id":"missing"}),
            json!({"id":"old","snippet":{"liveChatId":"a","actualStartTime":"2026-01-01T10:00:00Z"}}),
            json!({"id":"new","snippet":{"liveChatId":"b","actualStartTime":"2026-01-01T11:00:00Z"}}),
        ];
        for _ in 0..2 {
            assert_eq!(ordered_broadcasts(&items), ["new", "old", "missing"]);
            items.reverse();
        }
    }

    #[test]
    fn google_reasons_pick_the_code() {
        let body =
            |reason: &str| json!({ "error": { "code": 403, "errors": [{ "reason": reason }] } });
        assert_eq!(
            error_of(403, &body("quotaExceeded")).code,
            CoreErrorCode::QuotaExceeded
        );
        assert_eq!(
            error_of(403, &body("rateLimitExceeded")).code,
            CoreErrorCode::RateLimited
        );
        assert_eq!(
            error_of(403, &body("liveChatEnded")).code,
            CoreErrorCode::LiveChatEnded
        );
        assert_eq!(
            error_of(404, &body("liveChatNotFound")).code,
            CoreErrorCode::StreamNotLive
        );
        let scope = error_of(403, &body("insufficientPermissions"));
        assert_eq!(scope.code, CoreErrorCode::SessionExpired);
        assert_eq!(scope.data["missing_scope"], json!(WRITE_SCOPE));
        let details =
            json!([{ "error": { "details": [{ "reason": "ACCESS_TOKEN_SCOPE_INSUFFICIENT" }] } }]);
        assert_eq!(
            error_of(403, &details).data["missing_scope"],
            json!(WRITE_SCOPE)
        );
        assert_eq!(
            error_of(401, &Value::Null).code,
            CoreErrorCode::SessionExpired
        );
        assert_eq!(error_of(500, &Value::Null).code, CoreErrorCode::HttpStatus);
    }

    #[test]
    fn snake_keys_become_camel_keys() {
        let value = json!({ "next_page_token": "p", "items": [{ "author_details": { "is_chat_owner": true } }] });
        assert_eq!(
            camel_keys(value),
            json!({ "nextPageToken": "p", "items": [{ "authorDetails": { "isChatOwner": true } }] })
        );
    }
}
