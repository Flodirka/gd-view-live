//! The stream state of a Twitch API source (`docs/PLATFORMS.md`, Stream
//! capability): live state, viewers and start time from Get Streams, title and
//! category from Get Channel Information, start and end pushed by EventSub,
//! title and category edits for the channel owner.
//!
//! Get Streams can list a broadcast for a while after it ended. After an
//! EventSub `stream.offline`, a listed broadcast with the ended start time
//! counts as offline, so a late poll never reports the stream live again.

use crate::helix::{Helix, Validated};
use crate::ADAPTER_ID;
use gdv_core::adapter::AccountRole;
use gdv_core::stream::{StreamEdit, StreamEditField, StreamFields};
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde_json::{json, Map, Value};
use std::sync::Mutex;
use std::time::Duration;

/// The read interval of 0.2.7 (`TWITCH_VIEWER_POLL_INTERVAL_MS`, `twitch.js`
/// 1777): two Helix points every 30 s.
pub const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// The scope Modify Channel Information needs.
const EDIT_SCOPE: &str = "channel:manage:broadcast";

/// What the reads and edits need, known once the source's setup read the
/// account and the channel.
#[derive(Clone)]
struct Access {
    helix: Helix,
    channel_id: String,
    /// The account owns the channel and its token has the edit scope.
    owner: bool,
}

/// The stream part of one source. A guest source has no access and reads
/// nothing.
#[derive(Default)]
pub struct StreamState {
    access: Mutex<Option<Access>>,
    /// Start time of the broadcast EventSub reported ended.
    ended: Mutex<Option<String>>,
}

impl StreamState {
    pub fn set_access(&self, helix: Helix, channel_id: String, account: &Validated) {
        let owner = account.user_id == channel_id && account.has_scope(EDIT_SCOPE);
        if let Ok(mut slot) = self.access.lock() {
            *slot = Some(Access {
                helix,
                channel_id,
                owner,
            });
        }
    }

    fn access(&self) -> Option<Access> {
        self.access.lock().ok().and_then(|slot| slot.clone())
    }

    fn ended(&self) -> Option<String> {
        self.ended.lock().ok().and_then(|slot| slot.clone())
    }

    fn set_ended(&self, started_at: Option<String>) {
        if let Ok(mut slot) = self.ended.lock() {
            *slot = started_at;
        }
    }

    pub fn readable(&self) -> bool {
        self.access().is_some()
    }

    pub fn edit_fields(&self) -> Vec<StreamEditField> {
        match self.access() {
            Some(access) if access.owner => vec![StreamEditField::Title, StreamEditField::Category],
            _ => Vec::new(),
        }
    }

    /// Read the full state: both Helix reads, or the error of the first that
    /// failed.
    pub async fn refresh(&self) -> Result<StreamFields, CoreError> {
        let access = self
            .access()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        let (stream, channel) = tokio::try_join!(
            access.helix.live_stream(&access.channel_id),
            access.helix.channel(&access.channel_id),
        )?;
        Ok(fields(
            stream.as_ref(),
            channel.as_ref(),
            self.ended().as_deref(),
        ))
    }

    /// The state after an EventSub `stream.online` or `stream.offline`
    /// (`event` of the notification). The event decides the live state when
    /// Get Streams lags behind it.
    pub async fn pushed(&self, online: bool, event: &Value) -> StreamFields {
        let started_at = event["started_at"].as_str().map(str::to_string);
        if online {
            self.set_ended(None);
        } else if let Some(access) = self.access() {
            // The broadcast Get Streams still lists is the one that ended.
            let listed = access.helix.live_stream(&access.channel_id).await;
            if let Ok(Some(stream)) = listed {
                self.set_ended(stream["started_at"].as_str().map(str::to_string));
            }
        }
        let mut fields = self.refresh().await.unwrap_or_default();
        if online && fields.live != Some(true) {
            fields.live = Some(true);
            fields.viewers = None;
            fields.started_at = started_at;
        } else if !online {
            fields.live = Some(false);
        }
        fields
    }

    /// Edit title and category as the channel owner, then read the state
    /// Twitch confirms (`updateChannelInformation`, `twitch.js` 5525-5600):
    /// blank fields are not sent, a category name becomes its id.
    pub async fn edit(&self, kit: &Kit, edit: StreamEdit) -> Result<StreamFields, CoreError> {
        let refused = || CoreError::new(CoreErrorCode::StreamEditRefused);
        let access = self
            .access()
            .filter(|access| access.owner)
            .ok_or_else(refused)?;
        // A sign-out or a new sign-in since the start refuses the old token.
        let current = kit.credentials.api_token(ADAPTER_ID, AccountRole::Main)?;
        if current.is_none_or(|token| token.access_token != access.helix.token) {
            return Err(CoreError::new(CoreErrorCode::NotRunning));
        }
        let mut body = Map::new();
        if let Some(title) = edit
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            body.insert("title".into(), json!(title));
        }
        if let Some(category) = edit
            .category
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            let id = access.helix.category_id(category).await?.ok_or_else(|| {
                CoreError::with_data(
                    CoreErrorCode::StreamEditRefused,
                    json!({ "category_not_found": category }),
                )
            })?;
            body.insert("game_id".into(), json!(id));
        }
        if body.is_empty() {
            return Err(refused());
        }
        access
            .helix
            .modify_channel(&access.channel_id, &Value::Object(body))
            .await?;
        self.refresh().await
    }
}

/// The report from a Get Streams entry and a Get Channel Information entry.
/// Title and category come from the channel, which Twitch updates at once.
fn fields(stream: Option<&Value>, channel: Option<&Value>, ended: Option<&str>) -> StreamFields {
    let text = |value: Option<&Value>, key: &str| {
        value
            .and_then(|value| value[key].as_str())
            .map(str::to_string)
    };
    let live = stream.filter(|stream| {
        stream["type"] == "live" && (ended.is_none() || stream["started_at"].as_str() != ended)
    });
    StreamFields {
        live: Some(live.is_some()),
        title: text(channel, "title").or_else(|| text(stream, "title")),
        category: text(channel, "game_name").or_else(|| text(stream, "game_name")),
        viewers: live
            .and_then(|stream| stream["viewer_count"].as_u64())
            .map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        started_at: text(live, "started_at"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> Value {
        json!({
            "type": "live", "title": "Old title", "game_name": "Old game",
            "viewer_count": 42, "started_at": "2026-12-09T18:00:00Z"
        })
    }

    fn channel() -> Value {
        json!({ "title": "New title", "game_name": "Just Chatting" })
    }

    #[test]
    fn a_live_stream_reports_every_field_with_the_channel_text() {
        assert_eq!(
            fields(Some(&stream()), Some(&channel()), None),
            StreamFields {
                live: Some(true),
                title: Some("New title".into()),
                category: Some("Just Chatting".into()),
                viewers: Some(42),
                started_at: Some("2026-12-09T18:00:00Z".into()),
            }
        );
    }

    #[test]
    fn an_offline_channel_keeps_title_and_category() {
        assert_eq!(
            fields(None, Some(&channel()), None),
            StreamFields {
                live: Some(false),
                title: Some("New title".into()),
                category: Some("Just Chatting".into()),
                viewers: None,
                started_at: None,
            }
        );
    }

    #[test]
    fn zero_viewers_is_a_count() {
        let mut stream = stream();
        stream["viewer_count"] = json!(0);
        assert_eq!(fields(Some(&stream), None, None).viewers, Some(0));
    }

    #[test]
    fn an_ended_broadcast_that_is_still_listed_is_offline() {
        let got = fields(Some(&stream()), None, Some("2026-12-09T18:00:00Z"));
        assert_eq!(got.live, Some(false));
        assert_eq!(got.viewers, None);
        assert_eq!(got.started_at, None);
        assert_eq!(got.title.as_deref(), Some("Old title"));
        // A new broadcast is live again.
        let got = fields(Some(&stream()), None, Some("2026-12-09T12:00:00Z"));
        assert_eq!(got.live, Some(true));
    }
}
