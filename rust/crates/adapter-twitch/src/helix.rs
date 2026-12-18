//! The Twitch HTTP calls 0.2.7 makes in API mode, over the kit HTTP client:
//! token validation (`validateToken`, `twitch.js` 2121), Helix users
//! (`fetchTwitchUserProfile` 1664), badges (`fetchBadges` 3510), the
//! permission reads of `checkUserPermissions` (5853-5930), EventSub
//! subscriptions (4983) and chat send (`sendTwitchMainChatChunk` 3053,
//! `sendTwitchBotChatChunk` 3120).

use crate::directory::UserInfo;
use gdv_core::transport::http::{self, HttpRequest};
use gdv_core::{CoreError, CoreErrorCode};
use serde_json::{json, Value};
use std::time::Duration;

/// The addresses the adapter talks to. Tests point them at a local server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub helix: String,
    pub validate: String,
    pub irc: String,
    pub eventsub: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            helix: "https://api.twitch.tv/helix".into(),
            validate: "https://id.twitch.tv/oauth2/validate".into(),
            irc: "wss://irc-ws.chat.twitch.tv:443".into(),
            eventsub: "wss://eventsub.wss.twitch.tv/ws".into(),
        }
    }
}

/// Time 0.2.7 gives a profile or badge read (`fetchWithTimeout` 5000).
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Time 0.2.7 gives one chat send (`TWITCH_CHAT_SEND_TIMEOUT_MS`).
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// Most users one Helix `users` read names.
const USERS_PER_READ: usize = 100;

/// Who a token belongs to (`/oauth2/validate`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validated {
    pub client_id: String,
    pub login: String,
    pub user_id: String,
    pub scopes: Vec<String>,
}

impl Validated {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

/// Validate a token. `Ok(None)`: Twitch refused it (401 or 403).
pub async fn validate(endpoints: &Endpoints, token: &str) -> Result<Option<Validated>, CoreError> {
    let request =
        HttpRequest::get(&endpoints.validate).header("authorization", &format!("OAuth {token}"));
    let response = with_timeout(LOOKUP_TIMEOUT, http::request(request)).await?;
    if matches!(response.status, 401 | 403) {
        return Ok(None);
    }
    let data = response.success()?.json()?;
    let text = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    Ok(Some(Validated {
        client_id: text("client_id"),
        login: text("login"),
        user_id: text("user_id"),
        scopes: data
            .get("scopes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    }))
}

async fn with_timeout<T>(
    limit: Duration,
    future: impl std::future::Future<Output = Result<T, CoreError>>,
) -> Result<T, CoreError> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| CoreError::new(CoreErrorCode::ConnectFailed))?
}

/// Helix calls with one account's token.
#[derive(Clone)]
pub struct Helix {
    pub endpoints: Endpoints,
    pub client_id: String,
    pub token: String,
}

/// The debug form never shows the token.
impl std::fmt::Debug for Helix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Helix").finish_non_exhaustive()
    }
}

impl Helix {
    fn authorize(&self, request: HttpRequest) -> HttpRequest {
        request
            .header("client-id", &self.client_id)
            .bearer(&self.token)
    }

    async fn get(&self, path: &str) -> Result<Value, CoreError> {
        let request = self.authorize(HttpRequest::get(&format!("{}{path}", self.endpoints.helix)));
        with_timeout(LOOKUP_TIMEOUT, http::request(request))
            .await?
            .success()?
            .json()
    }

    /// Users by login (`by_id` false) or by id. Each asked key gets an
    /// answer; `None` when Helix knows no such user.
    pub async fn users(
        &self,
        keys: &[String],
        by_id: bool,
    ) -> Result<Vec<(String, Option<UserInfo>)>, CoreError> {
        let field = if by_id { "id" } else { "login" };
        let mut answers = Vec::new();
        for chunk in keys.chunks(USERS_PER_READ) {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(chunk.iter().map(|key| (field, key.as_str())))
                .finish();
            let data = self.get(&format!("/users?{query}")).await?;
            let found: Vec<UserInfo> = data
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(UserInfo::from_helix)
                .collect();
            for key in chunk {
                let user = found
                    .iter()
                    .find(|user| {
                        if by_id {
                            user.id == *key
                        } else {
                            user.login.eq_ignore_ascii_case(key)
                        }
                    })
                    .cloned();
                answers.push((key.clone(), user));
            }
        }
        Ok(answers)
    }

    /// Global and channel badge lists (`data` of each answer).
    pub async fn badges(&self, channel_id: &str) -> Result<(Value, Value), CoreError> {
        let global = self.get("/chat/badges/global").await?;
        let channel = self
            .get(&format!("/chat/badges?broadcaster_id={channel_id}"))
            .await?;
        Ok((global["data"].clone(), channel["data"].clone()))
    }

    /// `getModeratorStatus`: false on any failure.
    pub async fn is_moderator(&self, channel_id: &str, user_id: &str) -> bool {
        self.get(&format!(
            "/moderation/moderators?broadcaster_id={channel_id}&user_id={user_id}"
        ))
        .await
        .ok()
        .and_then(|data| data["data"].as_array().map(|list| !list.is_empty()))
        .unwrap_or(false)
    }

    /// The first `data` entry of a read, `None` when the list is empty.
    async fn first(&self, path: &str) -> Result<Option<Value>, CoreError> {
        let data = self.get(path).await?;
        Ok(data["data"]
            .as_array()
            .and_then(|list| list.first())
            .cloned())
    }

    /// Get Streams: the channel's broadcast, `None` while it is offline.
    pub async fn live_stream(&self, channel_id: &str) -> Result<Option<Value>, CoreError> {
        self.first(&format!("/streams?user_id={channel_id}")).await
    }

    /// Get Channel Information: title and category, live or not.
    pub async fn channel(&self, channel_id: &str) -> Result<Option<Value>, CoreError> {
        self.first(&format!("/channels?broadcaster_id={channel_id}"))
            .await
    }

    /// The category id for a name (`resolveGameId`, `twitch.js` 5471): a
    /// number is an id already; else the exact name, case ignored, else the
    /// first search result. `None` when the search finds nothing.
    pub async fn category_id(&self, name: &str) -> Result<Option<String>, CoreError> {
        if name.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(Some(name.to_string()));
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("query", name)
            .finish();
        let data = self.get(&format!("/search/categories?{query}")).await?;
        let items = data["data"].as_array().cloned().unwrap_or_default();
        let named = |item: &&Value| {
            item["name"]
                .as_str()
                .is_some_and(|found| found.to_lowercase() == name.to_lowercase())
        };
        Ok(items
            .iter()
            .find(named)
            .or(items.first())
            .and_then(|item| item["id"].as_str())
            .map(str::to_string))
    }

    /// Modify Channel Information (`updateChannelInformation`, `twitch.js`
    /// 5574). 403 answers `stream_edit_refused`: only the channel owner may
    /// edit.
    pub async fn modify_channel(&self, channel_id: &str, body: &Value) -> Result<(), CoreError> {
        let request = self.authorize(HttpRequest::json(
            "PATCH",
            &format!(
                "{}/channels?broadcaster_id={channel_id}",
                self.endpoints.helix
            ),
            body,
        ));
        let response = with_timeout(SEND_TIMEOUT, http::request(request)).await?;
        if response.status == 403 {
            return Err(CoreError::new(CoreErrorCode::StreamEditRefused));
        }
        response.success().map(|_| ())
    }

    /// Create one EventSub subscription on a WebSocket session. The HTTP
    /// status of the answer.
    pub async fn subscribe(
        &self,
        subscription: &Value,
        session_id: &str,
    ) -> Result<u16, CoreError> {
        let mut body = subscription.clone();
        body["transport"] = json!({ "method": "websocket", "session_id": session_id });
        let request = self.authorize(HttpRequest::json(
            "POST",
            &format!("{}/eventsub/subscriptions", self.endpoints.helix),
            &body,
        ));
        Ok(with_timeout(LOOKUP_TIMEOUT, http::request(request))
            .await?
            .status)
    }

    /// Send one chat message (`POST /chat/messages`). 401 answers
    /// `session_expired`; a message Twitch drops answers `protocol_error`
    /// with its drop reason.
    pub async fn send_chat(
        &self,
        channel_id: &str,
        sender_id: &str,
        message: &str,
        parent: Option<&str>,
    ) -> Result<(), CoreError> {
        let mut body =
            json!({ "broadcaster_id": channel_id, "sender_id": sender_id, "message": message });
        if let Some(id) = parent {
            body["reply_parent_message_id"] = json!(id);
        }
        let request = self.authorize(HttpRequest::json(
            "POST",
            &format!("{}/chat/messages", self.endpoints.helix),
            &body,
        ));
        let response = with_timeout(SEND_TIMEOUT, http::request(request))
            .await?
            .success()?;
        let data = response.json()?;
        let result = &data["data"][0];
        if result["is_sent"] == json!(true) && result["message_id"].is_string() {
            return Ok(());
        }
        Err(CoreError::with_data(
            CoreErrorCode::ProtocolError,
            json!({ "drop_reason": result["drop_reason"]["code"] }),
        ))
    }
}
