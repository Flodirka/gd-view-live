//! Core-owned stream state. This contract does not depend on a platform.

use crate::adapter::SourceId;
use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{future::Future, pin::Pin};
use tokio::sync::watch;

/// Frames only the core may send. The relay, `fakemsg` and `testAlert` drop them
/// when a client sends them.
pub(crate) fn reserved_frame(frame: &Value) -> bool {
    frame.get(crate::overlay::SETTINGS_CHANGED).is_some()
        || matches!(
            frame.get("event").and_then(Value::as_str),
            Some("stream_snapshot" | "viewer_update" | "viewer_updates")
        )
        || frame.get("action").and_then(Value::as_str) == Some("requestViewerCount")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamField {
    Live,
    Title,
    Category,
    Tags,
    Viewers,
    StartedAt,
    Description,
    Language,
    Visibility,
    Likes,
    Labels,
    Branded,
    Thumbnail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEditField {
    Title,
    Category,
    Tags,
    Description,
    Language,
    Visibility,
    Labels,
    Branded,
    Thumbnail,
}

/// Who can watch the broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamVisibility {
    Public,
    Unlisted,
    Private,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamCapabilities {
    pub read: Vec<StreamField>,
    pub edit: Vec<StreamEditField>,
    /// Content label ids the source can set, when it edits labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// The largest thumbnail file the source takes, when it edits the
    /// thumbnail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_max_bytes: Option<u32>,
}

impl StreamCapabilities {
    /// The content type of `image` when it is a JPEG or PNG within the
    /// declared size, else `None`.
    pub fn thumbnail_type(&self, image: &[u8]) -> Option<&'static str> {
        let max = self
            .thumbnail_max_bytes
            .map_or(usize::MAX, |max| max as usize);
        if image.is_empty() || image.len() > max {
            return None;
        }
        if image.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some("image/jpeg")
        } else if image.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some("image/png")
        } else {
            None
        }
    }
}

/// A full report from this source. `None` means unavailable. Start time uses
/// RFC 3339. Language is the platform's language code. Labels are the
/// platform's content label ids that are on. Thumbnail is a web address.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamFields {
    pub live: Option<bool>,
    pub title: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub viewers: Option<u32>,
    pub started_at: Option<String>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub visibility: Option<StreamVisibility>,
    pub likes: Option<u64>,
    pub labels: Option<Vec<String>>,
    pub branded: Option<bool>,
    pub thumbnail: Option<String>,
}

impl StreamFields {
    pub(crate) fn retain_declared(&mut self, read: &[StreamField]) {
        if !read.contains(&StreamField::Live) {
            self.live = None;
        }
        if !read.contains(&StreamField::Title) {
            self.title = None;
        }
        if !read.contains(&StreamField::Category) {
            self.category = None;
        }
        if !read.contains(&StreamField::Tags) {
            self.tags = None;
        }
        if self.live == Some(false) || !read.contains(&StreamField::Viewers) {
            self.viewers = None;
        }
        if self.live == Some(false) || !read.contains(&StreamField::StartedAt) {
            self.started_at = None;
        }
        if !read.contains(&StreamField::Description) {
            self.description = None;
        }
        if !read.contains(&StreamField::Language) {
            self.language = None;
        }
        if !read.contains(&StreamField::Visibility) {
            self.visibility = None;
        }
        if !read.contains(&StreamField::Likes) {
            self.likes = None;
        }
        if !read.contains(&StreamField::Labels) {
            self.labels = None;
        }
        if !read.contains(&StreamField::Branded) {
            self.branded = None;
        }
        if !read.contains(&StreamField::Thumbnail) {
            self.thumbnail = None;
        }
    }
}

/// The changed fields of one edit. Tags and labels are the full new lists.
/// The thumbnail is a JPEG or PNG image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamEdit {
    pub title: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub language: Option<String>,
    pub visibility: Option<StreamVisibility>,
    pub labels: Option<Vec<String>>,
    pub branded: Option<bool>,
    pub thumbnail: Option<Vec<u8>>,
}

impl StreamEdit {
    /// The fields this edit changes.
    pub fn fields(&self) -> Vec<StreamEditField> {
        [
            (self.title.is_some(), StreamEditField::Title),
            (self.category.is_some(), StreamEditField::Category),
            (self.tags.is_some(), StreamEditField::Tags),
            (self.description.is_some(), StreamEditField::Description),
            (self.language.is_some(), StreamEditField::Language),
            (self.visibility.is_some(), StreamEditField::Visibility),
            (self.labels.is_some(), StreamEditField::Labels),
            (self.branded.is_some(), StreamEditField::Branded),
            (self.thumbnail.is_some(), StreamEditField::Thumbnail),
        ]
        .into_iter()
        .filter_map(|(set, field)| set.then_some(field))
        .collect()
    }

    /// The edit changes something, and only fields in `edit`.
    pub fn allowed(&self, edit: &[StreamEditField]) -> bool {
        let fields = self.fields();
        !fields.is_empty() && fields.iter().all(|field| edit.contains(field))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSource {
    pub source_id: SourceId,
    pub adapter_id: String,
    pub stream: StreamCapabilities,
    pub fields: StreamFields,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSnapshot {
    pub revision: u64,
    pub sources: Vec<StreamSource>,
    pub viewers_total: u64,
    pub partial: bool,
}

impl StreamSnapshot {
    pub(crate) fn from_sources(revision: u64, mut sources: Vec<StreamSource>) -> Self {
        sources.sort_unstable_by_key(|source| source.source_id.0);
        let mut viewers_total = 0;
        let mut partial = false;
        for source in &sources {
            match (source.fields.live, source.fields.viewers) {
                (Some(false), _) => {}
                (_, Some(viewers)) => viewers_total += u64::from(viewers),
                (_, None) => partial = true,
            }
        }
        Self {
            revision,
            sources,
            viewers_total,
            partial,
        }
    }
}

pub type StreamOperation<T> = Pin<Box<dyn Future<Output = Result<T, CoreError>> + Send>>;

/// One reference per stream consumer. Chat subscriptions do not hold a reference.
pub(crate) struct StreamConsumer(watch::Sender<usize>);

impl StreamConsumer {
    pub(crate) fn new(demand: &watch::Sender<usize>) -> Self {
        demand.send_modify(|count| *count += 1);
        Self(demand.clone())
    }
}

impl Drop for StreamConsumer {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::StreamCapabilities;

    #[test]
    fn only_a_jpeg_or_png_within_the_declared_size_is_a_thumbnail() {
        let stream = StreamCapabilities {
            thumbnail_max_bytes: Some(8),
            ..Default::default()
        };
        assert_eq!(
            stream.thumbnail_type(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(
            stream.thumbnail_type(b"\x89PNG\r\n\x1a\n"),
            Some("image/png")
        );
        assert_eq!(stream.thumbnail_type(b"GIF89a"), None);
        assert_eq!(stream.thumbnail_type(&[]), None);
        assert_eq!(
            stream.thumbnail_type(&[0xFF, 0xD8, 0xFF, 0, 0, 0, 0, 0, 0]),
            None
        );
    }
}
