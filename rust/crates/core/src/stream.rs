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
    Viewers,
    StartedAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamEditField {
    Title,
    Category,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamCapabilities {
    pub read: Vec<StreamField>,
    pub edit: Vec<StreamEditField>,
}

/// A full report from this source. `None` means unavailable. Start time uses RFC 3339.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamFields {
    pub live: Option<bool>,
    pub title: Option<String>,
    pub category: Option<String>,
    pub viewers: Option<u32>,
    pub started_at: Option<String>,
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
        if self.live == Some(false) || !read.contains(&StreamField::Viewers) {
            self.viewers = None;
        }
        if self.live == Some(false) || !read.contains(&StreamField::StartedAt) {
            self.started_at = None;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamEdit {
    pub title: Option<String>,
    pub category: Option<String>,
}

impl StreamEdit {
    pub(crate) fn allowed(&self, edit: &[StreamEditField]) -> bool {
        (self.title.is_some() || self.category.is_some())
            && (self.title.is_none() || edit.contains(&StreamEditField::Title))
            && (self.category.is_none() || edit.contains(&StreamEditField::Category))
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
