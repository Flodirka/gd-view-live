//! The stream state of a YouTube API source (`docs/PLATFORMS.md`, Stream
//! capability): the source's broadcast from one `videos.list` read, and the
//! edits of the channel owner: snippet fields, visibility and thumbnail.
//!
//! `videos.update` replaces the whole part it gets: a field it does not get
//! is cleared. The edit reads the stored video first and writes every
//! writable field of the part back with only the changed fields new.

use crate::api::{Api, Endpoints};
use crate::{ADAPTER_ID, WRITE_SCOPE};
use gdv_core::adapter::{AccountRole, ApiSignin};
use gdv_core::stream::{
    StreamCapabilities, StreamEdit, StreamEditField, StreamFields, StreamVisibility,
};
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

/// The status fields `videos.update` writes (`youtube.html` 6236).
const WRITABLE_STATUS: &[&str] = &[
    "embeddable",
    "license",
    "publicStatsViewable",
    "publishAt",
    "selfDeclaredMadeForKids",
    "containsSyntheticMedia",
];

/// What the channel owner can change while the token has the write scope.
pub const EDIT_FIELDS: &[StreamEditField] = &[
    StreamEditField::Title,
    StreamEditField::Category,
    StreamEditField::Tags,
    StreamEditField::Description,
    StreamEditField::Language,
    StreamEditField::Visibility,
    StreamEditField::Thumbnail,
];

/// Largest thumbnail `thumbnails.set` takes. A video in the Movies category
/// takes 2 MiB; the API answers `invalidImage` for a larger one.
pub const MAX_THUMBNAIL_BYTES: u32 = 50 * 1024 * 1024;

/// Longest tag list `videos.update` takes, counted as `tags_length` does.
const MAX_TAGS_LENGTH: usize = 500;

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

    /// The owner can edit while the token has the write scope.
    pub fn edit_fields(&self) -> Vec<StreamEditField> {
        let writable = self
            .kit
            .credentials
            .api_token(ADAPTER_ID, AccountRole::Main)
            .ok()
            .flatten()
            .is_some_and(|token| token.scopes.iter().any(|scope| scope == WRITE_SCOPE));
        match self.access() {
            Some(access) if access.owner && writable => EDIT_FIELDS.to_vec(),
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
            tags: video
                .pointer("/snippet/tags")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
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
            description: text(video, "/snippet/description").filter(|text| !text.is_empty()),
            language: text(video, "/snippet/defaultAudioLanguage")
                .or_else(|| text(video, "/snippet/defaultLanguage")),
            visibility: video
                .pointer("/status/privacyStatus")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            likes: video
                .pointer("/statistics/likeCount")
                .and_then(Value::as_str)
                .and_then(|count| count.parse().ok()),
            thumbnail: ["medium", "high", "default"]
                .iter()
                .find_map(|size| text(video, &format!("/snippet/thumbnails/{size}/url"))),
            ..StreamFields::default()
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

    /// Apply an edit and return the stored state. Snippet fields go in one
    /// `videos.update`, visibility in another, the thumbnail in
    /// `thumbnails.set`. A title that does not come back as written answers
    /// `stream_edit_refused`.
    pub async fn edit(&self, edit: StreamEdit) -> Result<StreamFields, CoreError> {
        let refused = || CoreError::new(CoreErrorCode::StreamEditRefused);
        if !edit.allowed(&self.edit_fields()) {
            return Err(refused());
        }
        let access = self.access().ok_or_else(refused)?;
        let api = self.api().await?;
        let video = api.video(&access.video_id).await?.ok_or_else(refused)?;
        let thumbnail = match edit.thumbnail {
            Some(image) => Some((image_type(&image).ok_or_else(refused)?, image)),
            None => None,
        };
        // Every check that refuses runs before the first write.
        // A scheduled publish time keeps the video private (`youtube.html` 6234).
        let scheduled = video.pointer("/status/publishAt").is_some();
        if edit
            .visibility
            .is_some_and(|visibility| scheduled && visibility != StreamVisibility::Private)
        {
            return Err(refused());
        }
        let mut changes = Map::new();
        if let Some(title) = edit.title.as_deref().map(str::trim) {
            if title.is_empty() {
                return Err(refused());
            }
            changes.insert("title".into(), Value::from(title));
        }
        if let Some(language) = edit.language.as_deref().map(str::trim) {
            if language.is_empty() {
                return Err(refused());
            }
            changes.insert("defaultAudioLanguage".into(), Value::from(language));
        }
        if let Some(category) = edit.category.as_deref().map(str::trim) {
            // A video always has a category: an empty one is refused.
            if category.is_empty() {
                return Err(refused());
            }
            let id = api.category_id(category).await?.ok_or_else(|| {
                CoreError::with_data(
                    CoreErrorCode::StreamEditRefused,
                    serde_json::json!({ "category_not_found": category }),
                )
            })?;
            changes.insert("categoryId".into(), Value::from(id));
        }
        if let Some(tags) = edit.tags {
            let tags: Vec<_> = tags
                .iter()
                .map(|tag| tag.trim())
                .filter(|tag| !tag.is_empty())
                .collect();
            if tags_length(&tags) > MAX_TAGS_LENGTH {
                return Err(refused());
            }
            changes.insert("tags".into(), Value::from(tags));
        }
        if let Some(description) = edit.description {
            changes.insert("description".into(), Value::from(description.trim()));
        }
        if !changes.is_empty() {
            let snippet = writable(&video["snippet"], WRITABLE, &changes);
            let stored = api.update_snippet(&access.video_id, snippet).await?;
            if changes
                .get("title")
                .is_some_and(|title| stored.pointer("/snippet/title") != Some(title))
            {
                return Err(refused());
            }
        }
        if let Some(visibility) = edit.visibility {
            let mut change = Map::new();
            change.insert(
                "privacyStatus".into(),
                serde_json::to_value(visibility).unwrap_or_default(),
            );
            let status = writable(&video["status"], WRITABLE_STATUS, &change);
            api.update_status(&access.video_id, status).await?;
        }
        if let Some((mime, image)) = thumbnail {
            api.set_thumbnail(&access.video_id, image, mime).await?;
        }
        let video = api.video(&access.video_id).await?.ok_or_else(refused)?;
        Ok(self.fields(&api, &video).await)
    }
}

/// The length YouTube counts for a tag list: the characters of every tag, a
/// comma between tags, and two quotes around a tag with a space.
fn tags_length(tags: &[&str]) -> usize {
    let quoted = tags.iter().filter(|tag| tag.contains(' ')).count() * 2;
    let text: usize = tags.iter().map(|tag| tag.chars().count()).sum();
    text + quoted + tags.len().saturating_sub(1)
}

/// A text field of the video.
fn text(video: &Value, pointer: &str) -> Option<String> {
    video
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The content type of a JPEG or PNG that `thumbnails.set` takes.
pub fn image_type(image: &[u8]) -> Option<&'static str> {
    StreamCapabilities {
        thumbnail_max_bytes: Some(MAX_THUMBNAIL_BYTES),
        ..StreamCapabilities::default()
    }
    .thumbnail_type(image)
}

/// The part to write back: every writable field as stored, then the
/// changes.
pub fn writable(stored: &Value, keys: &[&str], changes: &Map<String, Value>) -> Value {
    let mut part = Map::new();
    for key in keys {
        if let Some(value) = stored.get(*key) {
            part.insert((*key).to_string(), value.clone());
        }
    }
    part.extend(changes.clone());
    Value::Object(part)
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
        let mut changes = Map::new();
        changes.insert("title".into(), json!("new"));
        assert_eq!(
            writable(&stored, WRITABLE, &changes),
            json!({ "title": "new", "categoryId": "20", "description": "keep me",
                "tags": ["a", "b"], "defaultLanguage": "en" })
        );
    }

    #[test]
    fn a_tag_with_a_space_counts_its_quotes_and_tags_count_their_commas() {
        assert_eq!(tags_length(&[]), 0);
        assert_eq!(tags_length(&["ab", "c d"]), 2 + 1 + 3 + 2);
        let long = "x".repeat(MAX_TAGS_LENGTH);
        assert_eq!(tags_length(&[long.as_str()]), MAX_TAGS_LENGTH);
        assert!(tags_length(&[long.as_str(), "y"]) > MAX_TAGS_LENGTH);
    }

    #[test]
    fn only_a_small_jpeg_or_png_is_a_thumbnail() {
        assert_eq!(image_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(image_type(b"GIF89a"), None);
        assert_eq!(image_type(&[]), None);
        let mut big = vec![0xFF, 0xD8, 0xFF];
        big.resize(MAX_THUMBNAIL_BYTES as usize + 1, 0);
        assert_eq!(image_type(&big), None);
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
