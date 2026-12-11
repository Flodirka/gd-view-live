//! The stream state of a YouTube API source (`docs/PLATFORMS.md`, Stream
//! capability): live state, title, category, viewers and start time of the
//! source's broadcast from `videos.list`, and the title edit for the
//! channel owner.
//!
//! `videos.update` replaces the whole snippet: a field it does not get is
//! cleared. The edit reads the stored snippet first and writes every
//! writable field back with only the title changed.

use crate::api::{Api, Endpoints};
use crate::{ADAPTER_ID, WRITE_SCOPE};
use gdv_core::adapter::{AccountRole, ApiSignin};
use gdv_core::stream::{StreamEdit, StreamEditField, StreamFields};
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// One `videos.list` read (1 unit) a minute: 60 units an hour.
pub const POLL_INTERVAL: Duration = Duration::from_secs(60);

/// The snippet fields `videos.update` writes; any other is read-only.
const WRITABLE: &[&str] = &[
    "title",
    "categoryId",
    "description",
    "tags",
    "defaultLanguage",
    "defaultAudioLanguage",
];

/// What the reads and edits need, known once the source found its
/// broadcast.
#[derive(Clone)]
struct Access {
    video_id: String,
    /// The broadcast belongs to the signed-in channel.
    owner: bool,
}

pub struct StreamState {
    kit: Kit,
    endpoints: Endpoints,
    signin: ApiSignin,
    access: Mutex<Option<Access>>,
    categories: Mutex<HashMap<String, String>>,
}

impl StreamState {
    pub fn new(kit: Kit, endpoints: Endpoints, signin: ApiSignin) -> Self {
        Self {
            kit,
            endpoints,
            signin,
            access: Mutex::default(),
            categories: Mutex::default(),
        }
    }

    pub fn set_access(&self, video_id: String, owner: bool) {
        if let Ok(mut access) = self.access.lock() {
            *access = Some(Access { video_id, owner });
        }
    }

    fn access(&self) -> Option<Access> {
        self.access.lock().ok().and_then(|access| access.clone())
    }

    pub fn readable(&self) -> bool {
        self.access().is_some()
    }

    /// The title is editable for the owner while the token has the write
    /// scope.
    pub fn edit_fields(&self) -> Vec<StreamEditField> {
        let writable = self
            .kit
            .credentials
            .api_token(ADAPTER_ID, AccountRole::Main)
            .ok()
            .flatten()
            .is_some_and(|token| token.scopes.iter().any(|scope| scope == WRITE_SCOPE));
        match self.access() {
            Some(access) if access.owner && writable => vec![StreamEditField::Title],
            _ => Vec::new(),
        }
    }

    async fn api(&self) -> Result<Api, CoreError> {
        let token = self
            .kit
            .credentials
            .fresh_api_token(ADAPTER_ID, AccountRole::Main, self.signin)
            .await?
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        Ok(Api {
            endpoints: self.endpoints.clone(),
            token: token.access_token,
        })
    }

    /// The fields of a video as the API gives them.
    async fn fields(&self, api: &Api, video: &Value) -> StreamFields {
        let details = video.get("liveStreamingDetails");
        let started = details
            .and_then(|details| details.get("actualStartTime"))
            .and_then(Value::as_str);
        let ended = details.is_some_and(|details| details.get("actualEndTime").is_some());
        let category_id = video
            .pointer("/snippet/categoryId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        StreamFields {
            live: Some(started.is_some() && !ended),
            title: video
                .pointer("/snippet/title")
                .and_then(Value::as_str)
                .map(str::to_string),
            category: self.category(api, category_id).await,
            viewers: details
                .and_then(|details| details.get("concurrentViewers"))
                .and_then(|value| {
                    value
                        .as_str()
                        .and_then(|text| text.parse().ok())
                        .or(value.as_u64())
                })
                .and_then(|viewers| u32::try_from(viewers).ok()),
            started_at: started.map(str::to_string),
        }
    }

    /// A category name, read once per id.
    async fn category(&self, api: &Api, id: &str) -> Option<String> {
        if id.is_empty() {
            return None;
        }
        if let Some(name) = self.categories.lock().ok()?.get(id).cloned() {
            return Some(name);
        }
        let name = api.category_name(id).await.ok().flatten()?;
        self.categories
            .lock()
            .ok()?
            .insert(id.to_string(), name.clone());
        Some(name)
    }

    pub async fn refresh(&self) -> Result<StreamFields, CoreError> {
        let access = self
            .access()
            .ok_or_else(|| CoreError::new(CoreErrorCode::NotRunning))?;
        let api = self.api().await?;
        match api.video(&access.video_id).await? {
            Some(video) => Ok(self.fields(&api, &video).await),
            None => Ok(StreamFields {
                live: Some(false),
                ..StreamFields::default()
            }),
        }
    }

    /// Change the title and return the stored state. A video whose title
    /// does not come back changed answers `stream_edit_refused`.
    pub async fn edit(&self, edit: StreamEdit) -> Result<StreamFields, CoreError> {
        let refused = || CoreError::new(CoreErrorCode::StreamEditRefused);
        let title = edit
            .title
            .filter(|_| edit.category.is_none())
            .ok_or_else(refused)?;
        if !self.edit_fields().contains(&StreamEditField::Title) {
            return Err(refused());
        }
        let access = self.access().ok_or_else(refused)?;
        let api = self.api().await?;
        let video = api.video(&access.video_id).await?.ok_or_else(refused)?;
        let snippet = writable_snippet(&video["snippet"], &title);
        let stored = api.update_snippet(&access.video_id, snippet).await?;
        if stored.pointer("/snippet/title").and_then(Value::as_str) != Some(title.as_str()) {
            return Err(refused());
        }
        let video = api.video(&access.video_id).await?.ok_or_else(refused)?;
        Ok(self.fields(&api, &video).await)
    }
}

/// The snippet to write back: every writable field as stored, the new
/// title.
pub fn writable_snippet(stored: &Value, title: &str) -> Value {
    let mut snippet = Map::new();
    for key in WRITABLE {
        if let Some(value) = stored.get(*key) {
            snippet.insert((*key).to_string(), value.clone());
        }
    }
    snippet.insert("title".into(), Value::from(title));
    Value::Object(snippet)
}

/// An RFC 3339 time plus seconds, as `toISOString` writes it.
pub fn add_seconds(time: &str, seconds: u64) -> Option<String> {
    let ms = gdv_core::time::parse_rfc3339_ms(time)?;
    Some(gdv_core::time::iso_string(
        ms + i64::try_from(seconds).ok()? * 1000,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_title_edit_keeps_every_other_writable_field() {
        let stored = json!({
            "title": "old", "categoryId": "20", "description": "keep me", "tags": ["a", "b"],
            "defaultLanguage": "en", "channelId": "UCx", "thumbnails": {}, "liveBroadcastContent": "live",
        });
        assert_eq!(
            writable_snippet(&stored, "new"),
            json!({ "title": "new", "categoryId": "20", "description": "keep me",
                "tags": ["a", "b"], "defaultLanguage": "en" })
        );
    }

    #[test]
    fn seconds_add_to_a_time_as_javascript_prints_it() {
        assert_eq!(
            add_seconds("2024-02-28T23:59:00Z", 120).as_deref(),
            Some("2024-02-29T00:01:00.000Z")
        );
        assert_eq!(add_seconds("not a time", 120), None);
    }
}
