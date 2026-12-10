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

/// Days since 1970-01-01 of a civil date (H. Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = (month + 9) % 12;
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Milliseconds since 1970 of an RFC 3339 time (`2026-01-01T00:00:00Z`,
/// with optional fraction and offset).
pub fn parse_time_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
    {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let mut rest = &text[19..];
    let mut millis = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let padded = format!("{:0<3}", &fraction[..digits.min(3)]);
        millis = padded.parse::<i64>().ok()?;
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            sign * (hours * 60 + minutes) * 60
        }
    };
    let days = days_from_civil(year, month, day);
    Some(((days * 86_400 + hour * 3600 + minute * 60 + second - offset) * 1000) + millis)
}

/// `Date.prototype.toISOString` of milliseconds since 1970.
pub fn iso_time(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second, millis) = (
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000,
    );
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// An RFC 3339 time plus seconds, as `toISOString` writes it.
pub fn add_seconds(time: &str, seconds: u64) -> Option<String> {
    let ms = parse_time_ms(time)?;
    Some(iso_time(ms + i64::try_from(seconds).ok()? * 1000))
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
    fn times_parse_and_print_as_javascript_does() {
        assert_eq!(parse_time_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_time_ms("2026-03-01T10:00:00.5+01:00"),
            Some(1_772_355_600_500)
        );
        assert_eq!(iso_time(1_772_355_600_500), "2026-03-01T09:00:00.500Z");
        assert_eq!(
            add_seconds("2024-02-28T23:59:00Z", 120).as_deref(),
            Some("2024-02-29T00:01:00.000Z")
        );
        assert_eq!(parse_time_ms("not a time"), None);
    }
}
