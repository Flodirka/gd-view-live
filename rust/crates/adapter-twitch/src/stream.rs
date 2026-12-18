//! The stream state of a Twitch API source (`docs/PLATFORMS.md`, Stream
//! capability): live state, viewers and start time from Get Streams, title and
//! category from Get Channel Information, start and end pushed by EventSub,
//! title and category edits for the channel owner.
//!
//! Get Streams can list a broadcast for a while after it ended. After an
//! EventSub `stream.offline`, a listed broadcast with the ended start time
//! counts as offline, so a late poll never reports the stream live again.
//! The ended start time stays after a new `stream.online`, because Get
//! Streams can still list the ended broadcast when the streamer restarts.
//! Get Streams can also list a new broadcast only a while after it started.
//! After an EventSub `stream.online`, the event's start holds the live state
//! until a read lists the broadcast, so an early poll never reports the
//! stream offline.

use crate::helix::{Helix, Validated};
use crate::ADAPTER_ID;
use gdv_core::adapter::AccountRole;
use gdv_core::stream::{StreamEdit, StreamEditField, StreamFields};
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The read interval of 0.2.7 (`TWITCH_VIEWER_POLL_INTERVAL_MS`, `twitch.js`
/// 1777): two Helix points every 30 s.
pub const POLL_INTERVAL: Duration = Duration::from_secs(30);

/// How long an EventSub start holds the live state while Get Streams does
/// not list the broadcast. Get Streams can lag `stream.online` by a minute or
/// more; five minutes covers several such lags. The limit also ends a hold
/// whose `stream.offline` never arrived, for example during an EventSub
/// reconnect, so such a source shows offline again within ten polls.
pub const START_HOLD: Duration = Duration::from_secs(5 * 60);

/// The scope Modify Channel Information needs.
const EDIT_SCOPE: &str = "channel:manage:broadcast";

/// What the channel owner can change with Modify Channel Information.
pub const EDIT_FIELDS: &[StreamEditField] = &[
    StreamEditField::Title,
    StreamEditField::Category,
    StreamEditField::Tags,
    StreamEditField::Language,
    StreamEditField::Labels,
    StreamEditField::Branded,
];

/// The content classification labels a channel owner can set. Twitch sets
/// `MatureGame` from the category.
pub const LABELS: &[&str] = &[
    "DebatedSocialIssuesAndPolitics",
    "DrugsIntoxication",
    "SexualThemes",
    "ViolentGraphic",
    "Gambling",
    "ProfanityVulgarity",
];

/// Size of the live preview image Get Streams fills into its address.
const THUMBNAIL_SIZE: (&str, &str) = ("640", "360");

/// What the reads and edits need, known once the source's setup read the
/// account and the channel.
#[derive(Clone)]
struct Access {
    helix: Helix,
    channel_id: String,
    /// The account owns the channel and its token has the edit scope.
    owner: bool,
}

/// A broadcast EventSub reported started that Get Streams does not list yet.
#[derive(Clone)]
struct Started {
    /// The event's `started_at`.
    at: Option<String>,
    since: Instant,
}

impl Started {
    fn holds(&self, now: Instant) -> bool {
        now.duration_since(self.since) < START_HOLD
    }
}

/// The stream part of one source. A guest source has no access and reads
/// nothing.
#[derive(Default)]
pub struct StreamState {
    access: Mutex<Option<Access>>,
    /// Start time of the last broadcast EventSub reported ended. A new start
    /// keeps it: Get Streams can list the ended broadcast after the new
    /// `stream.online`, and only another start time is the new broadcast.
    ended: Mutex<Option<String>>,
    /// The broadcast EventSub reported started, until a read lists it.
    started: Mutex<Option<Started>>,
    /// Count of edits Twitch confirmed.
    edits: AtomicU64,
}

impl StreamState {
    pub fn set_access(&self, helix: Helix, channel_id: String, account: &Validated, own: bool) {
        let owner = own && account.user_id == channel_id && account.has_scope(EDIT_SCOPE);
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

    fn started(&self) -> Option<Started> {
        self.started.lock().ok().and_then(|slot| slot.clone())
    }

    fn set_started(&self, started: Option<Started>) {
        if let Ok(mut slot) = self.started.lock() {
            *slot = started;
        }
    }

    pub fn readable(&self) -> bool {
        self.access().is_some()
    }

    pub fn edit_fields(&self) -> Vec<StreamEditField> {
        match self.access() {
            Some(access) if access.owner => EDIT_FIELDS.to_vec(),
            _ => Vec::new(),
        }
    }

    /// Read the full state: both Helix reads, or the error of the first that
    /// failed.
    pub async fn refresh(&self) -> Result<StreamFields, CoreError> {
        let access = self
            .access()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        // A read that started before a confirmed edit reads again, so it
        // never reports the title and category from before the edit
        // (`channelInformationGeneration`, `twitch.js` 5504-5532).
        let (stream, channel) = loop {
            let edits = self.edits.load(Ordering::Acquire);
            let read = tokio::try_join!(
                access.helix.live_stream(&access.channel_id),
                access.helix.channel(&access.channel_id),
            )?;
            if self.edits.load(Ordering::Acquire) == edits {
                break read;
            }
        };
        let (ended, started, now) = (self.ended(), self.started(), Instant::now());
        // The hold ends once a read lists the broadcast or its limit passed.
        if started.as_ref().is_some_and(|started| {
            listed(stream.as_ref(), ended.as_deref()).is_some() || !started.holds(now)
        }) {
            self.set_started(None);
        }
        Ok(fields(
            stream.as_ref(),
            channel.as_ref(),
            ended.as_deref(),
            started.as_ref(),
            now,
        ))
    }

    /// The state after an EventSub `stream.online` or `stream.offline`
    /// (`event` of the notification). The event decides the live state when
    /// Get Streams lags behind it.
    pub async fn pushed(&self, online: bool, event: &Value) -> StreamFields {
        if online {
            self.set_started(Some(Started {
                at: event["started_at"].as_str().map(str::to_string),
                since: Instant::now(),
            }));
        } else {
            self.set_started(None);
            if let Some(access) = self.access() {
                // The broadcast Get Streams still lists is the one that ended.
                let listed = access.helix.live_stream(&access.channel_id).await;
                if let Ok(Some(stream)) = listed {
                    self.set_ended(stream["started_at"].as_str().map(str::to_string));
                }
            }
        }
        let started = self.started();
        let mut fields = match self.refresh().await {
            Ok(fields) => fields,
            Err(_) => fields(None, None, None, started.as_ref(), Instant::now()),
        };
        if !online {
            fields.live = Some(false);
        }
        fields
    }

    /// Edit the channel information as the channel owner, then read the
    /// state Twitch confirms (`updateChannelInformation`, `twitch.js`
    /// 5530-5600): Twitch refuses an empty title; an empty category unsets
    /// the game; an empty tag list removes every tag. Labels are the full set
    /// that is on: every other settable label goes off.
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
        if let Some(title) = edit.title.as_deref().map(str::trim) {
            if title.is_empty() {
                return Err(refused());
            }
            body.insert("title".into(), json!(title));
        }
        if let Some(category) = edit.category.as_deref().map(str::trim) {
            let id = if category.is_empty() {
                "0".into()
            } else {
                access.helix.category_id(category).await?.ok_or_else(|| {
                    CoreError::with_data(
                        CoreErrorCode::StreamEditRefused,
                        json!({ "category_not_found": category }),
                    )
                })?
            };
            body.insert("game_id".into(), json!(id));
        }
        if let Some(tags) = edit.tags {
            let tags = clean_list(tags);
            if !valid_tags(&tags) {
                return Err(refused());
            }
            body.insert("tags".into(), json!(tags));
        }
        if let Some(language) = edit.language.as_deref().map(str::trim) {
            if language.is_empty() {
                return Err(refused());
            }
            body.insert(
                "broadcaster_language".into(),
                json!(language.to_lowercase()),
            );
        }
        if let Some(labels) = edit.labels {
            if labels.iter().any(|label| !LABELS.contains(&label.as_str())) {
                return Err(refused());
            }
            let labels: Vec<_> = LABELS
                .iter()
                .map(|id| json!({ "id": id, "is_enabled": labels.iter().any(|label| label == id) }))
                .collect();
            body.insert("content_classification_labels".into(), json!(labels));
        }
        if let Some(branded) = edit.branded {
            body.insert("is_branded_content".into(), json!(branded));
        }
        if body.is_empty() {
            return Err(refused());
        }
        access
            .helix
            .modify_channel(&access.channel_id, &Value::Object(body))
            .await?;
        self.edits.fetch_add(1, Ordering::AcqRel);
        self.refresh().await
    }
}

/// The live broadcast a Get Streams entry lists, unless it is the one
/// EventSub reported ended.
fn listed<'a>(stream: Option<&'a Value>, ended: Option<&str>) -> Option<&'a Value> {
    stream.filter(|stream| {
        stream["type"] == "live" && (ended.is_none() || stream["started_at"].as_str() != ended)
    })
}

/// The report from a Get Streams entry and a Get Channel Information entry.
/// Title and category come from the channel, which Twitch updates at once.
/// A start EventSub reported, within its hold, keeps the source live while
/// Get Streams does not list the broadcast; the count stays unknown.
fn fields(
    stream: Option<&Value>,
    channel: Option<&Value>,
    ended: Option<&str>,
    started: Option<&Started>,
    now: Instant,
) -> StreamFields {
    let text = |value: Option<&Value>, key: &str| {
        value
            .and_then(|value| value[key].as_str())
            .map(str::to_string)
    };
    let live = listed(stream, ended);
    let held = started.filter(|started| live.is_none() && started.holds(now));
    StreamFields {
        live: Some(live.is_some() || held.is_some()),
        title: text(channel, "title").or_else(|| text(stream, "title")),
        category: text(channel, "game_name")
            .or_else(|| text(stream, "game_name"))
            .filter(|name| !name.is_empty()),
        tags: channel
            .and_then(|v| v.get("tags"))
            .or_else(|| live.and_then(|v| v.get("tags")))
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        viewers: live
            .and_then(|stream| stream["viewer_count"].as_u64())
            .map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        started_at: text(live, "started_at").or_else(|| held.and_then(|held| held.at.clone())),
        language: text(channel, "broadcaster_language").filter(|code| !code.is_empty()),
        labels: channel
            .and_then(|v| v.get("content_classification_labels"))
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        branded: channel.and_then(|v| v["is_branded_content"].as_bool()),
        thumbnail: text(live, "thumbnail_url").map(|address| {
            address
                .replace("{width}", THUMBNAIL_SIZE.0)
                .replace("{height}", THUMBNAIL_SIZE.1)
        }),
        ..StreamFields::default()
    }
}

/// A list without blanks and repeats, as the user typed it.
fn clean_list(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim();
        if !item.is_empty() && !out.iter().any(|seen| seen.eq_ignore_ascii_case(item)) {
            out.push(item.to_string());
        }
    }
    out
}

/// Twitch takes at most 10 tags of 1 to 25 letters or digits each
/// (`twitch.js` 5546-5550).
fn valid_tags(tags: &[String]) -> bool {
    tags.len() <= 10
        && tags.iter().all(|tag| {
            (1..=25).contains(&tag.chars().count()) && tag.chars().all(char::is_alphanumeric)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_ten_words_of_letters_or_digits() {
        let tags = |list: &[&str]| list.iter().map(|tag| tag.to_string()).collect::<Vec<_>>();
        assert!(valid_tags(&tags(&["Coop", "Русский", "4K"])));
        assert!(valid_tags(&[]));
        assert!(!valid_tags(&tags(&["co-op"])));
        assert!(!valid_tags(&tags(&["two words"])));
        assert!(!valid_tags(&tags(&[&"x".repeat(26)])));
        assert!(valid_tags(&tags(&[&"x".repeat(25)])));
        let eleven: Vec<String> = (0..11).map(|n| format!("t{n}")).collect();
        assert!(!valid_tags(&eleven));
    }

    #[test]
    fn a_list_drops_blanks_and_repeats() {
        assert_eq!(
            clean_list(vec![" Art ".into(), "".into(), "art".into(), "Coop".into()]),
            ["Art", "Coop"]
        );
    }

    fn stream() -> Value {
        json!({
            "type": "live", "title": "Old title", "game_name": "Old game",
            "viewer_count": 42, "started_at": "2026-12-09T18:00:00Z",
            "thumbnail_url": "https://static-cdn.jtvnw.net/previews-ttv/live_user_x-{width}x{height}.jpg"
        })
    }

    fn channel() -> Value {
        json!({
            "title": "New title", "game_name": "Just Chatting", "tags": ["Music"],
            "broadcaster_language": "en", "content_classification_labels": ["Gambling"],
            "is_branded_content": false
        })
    }

    #[test]
    fn a_live_stream_reports_every_field_with_the_channel_text() {
        assert_eq!(
            fields(
                Some(&stream()),
                Some(&channel()),
                None,
                None,
                Instant::now()
            ),
            StreamFields {
                live: Some(true),
                title: Some("New title".into()),
                category: Some("Just Chatting".into()),
                tags: Some(vec!["Music".into()]),
                viewers: Some(42),
                started_at: Some("2026-12-09T18:00:00Z".into()),
                language: Some("en".into()),
                labels: Some(vec!["Gambling".into()]),
                branded: Some(false),
                thumbnail: Some(
                    "https://static-cdn.jtvnw.net/previews-ttv/live_user_x-640x360.jpg".into()
                ),
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_offline_channel_keeps_title_and_category() {
        assert_eq!(
            fields(None, Some(&channel()), None, None, Instant::now()),
            StreamFields {
                live: Some(false),
                title: Some("New title".into()),
                category: Some("Just Chatting".into()),
                tags: Some(vec!["Music".into()]),
                viewers: None,
                started_at: None,
                language: Some("en".into()),
                labels: Some(vec!["Gambling".into()]),
                branded: Some(false),
                ..Default::default()
            }
        );
    }

    #[test]
    fn zero_viewers_is_a_count() {
        let mut stream = stream();
        stream["viewer_count"] = json!(0);
        assert_eq!(
            fields(Some(&stream), None, None, None, Instant::now()).viewers,
            Some(0)
        );
    }

    #[test]
    fn an_ended_broadcast_that_is_still_listed_is_offline() {
        let got = fields(
            Some(&stream()),
            None,
            Some("2026-12-09T18:00:00Z"),
            None,
            Instant::now(),
        );
        assert_eq!(got.live, Some(false));
        assert_eq!(got.viewers, None);
        assert_eq!(got.started_at, None);
        assert_eq!(got.title.as_deref(), Some("Old title"));
        // A new broadcast is live again.
        let got = fields(
            Some(&stream()),
            None,
            Some("2026-12-09T12:00:00Z"),
            None,
            Instant::now(),
        );
        assert_eq!(got.live, Some(true));
    }

    fn started(since: Instant) -> Started {
        Started {
            at: Some("2026-12-09T20:00:00Z".into()),
            since,
        }
    }

    #[test]
    fn a_pushed_start_holds_the_live_state_while_get_streams_lists_nothing() {
        let since = Instant::now();
        let got = fields(None, Some(&channel()), None, Some(&started(since)), since);
        assert_eq!(
            got,
            StreamFields {
                live: Some(true),
                title: Some("New title".into()),
                category: Some("Just Chatting".into()),
                tags: Some(vec!["Music".into()]),
                viewers: None,
                started_at: Some("2026-12-09T20:00:00Z".into()),
                language: Some("en".into()),
                labels: Some(vec!["Gambling".into()]),
                branded: Some(false),
                ..Default::default()
            }
        );
    }

    #[test]
    fn a_listed_broadcast_ends_the_hold() {
        let since = Instant::now();
        let got = fields(Some(&stream()), None, None, Some(&started(since)), since);
        assert_eq!(got.viewers, Some(42));
        assert_eq!(got.started_at.as_deref(), Some("2026-12-09T18:00:00Z"));
        assert!(listed(Some(&stream()), None).is_some());
    }

    #[test]
    fn the_hold_ends_at_its_limit() {
        let since = Instant::now();
        let held = fields(
            None,
            None,
            None,
            Some(&started(since)),
            since + START_HOLD - Duration::from_secs(1),
        );
        assert_eq!(held.live, Some(true));
        let got = fields(None, None, None, Some(&started(since)), since + START_HOLD);
        assert_eq!(got.live, Some(false));
        assert_eq!(got.started_at, None);
        assert!(!started(since).holds(since + START_HOLD));
    }

    #[test]
    fn the_ended_broadcast_listed_during_a_new_hold_keeps_the_hold() {
        let since = Instant::now();
        let ended = Some("2026-12-09T18:00:00Z");
        assert!(listed(Some(&stream()), ended).is_none());
        let got = fields(Some(&stream()), None, ended, Some(&started(since)), since);
        assert_eq!(got.live, Some(true));
        assert_eq!(got.started_at.as_deref(), Some("2026-12-09T20:00:00Z"));
        assert_eq!(got.viewers, None);
    }

    #[test]
    fn the_new_broadcast_listed_ends_the_hold_after_a_restart() {
        let since = Instant::now();
        let mut new = stream();
        new["started_at"] = json!("2026-12-09T20:00:00Z");
        new["viewer_count"] = json!(7);
        let ended = Some("2026-12-09T18:00:00Z");
        assert!(listed(Some(&new), ended).is_some());
        let got = fields(Some(&new), None, ended, Some(&started(since)), since);
        assert_eq!(got.live, Some(true));
        assert_eq!(got.viewers, Some(7));
        assert_eq!(got.started_at.as_deref(), Some("2026-12-09T20:00:00Z"));
    }

    #[tokio::test]
    async fn an_online_event_keeps_the_ended_start_time() {
        let state = StreamState::default();
        state.set_ended(Some("2026-12-09T18:00:00Z".into()));
        let got = state
            .pushed(true, &json!({ "started_at": "2026-12-09T20:00:00Z" }))
            .await;
        assert_eq!(state.ended().as_deref(), Some("2026-12-09T18:00:00Z"));
        assert_eq!(got.live, Some(true));
        assert_eq!(got.started_at.as_deref(), Some("2026-12-09T20:00:00Z"));
    }
}
