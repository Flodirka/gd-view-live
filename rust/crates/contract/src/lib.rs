//! Contract types for the GD View Live boundary contract (`docs/CONTRACT.md`, T145).
//!
//! Every type here mirrors one JSON Schema in `contract/schema/`. Frames keep
//! their unknown fields in `extra`, because the overlays pass unknown payload
//! fields through (additionalProperties: true in every schema). No IO, no
//! threads, no interface text.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Flattened catch-all for additionalProperties frames, ordered for stable diffs.
pub type Extra = BTreeMap<String, Value>;

/// Schema version of the contract this crate mirrors.
pub const SCHEMA_VERSION: &str = "https://json-schema.org/draft/2020-12/schema";

// ---------------------------------------------------------------------------
// message.schema.json — one chat row or system event (B2 capture, B1 relay).
// ---------------------------------------------------------------------------

/// A chat message or event payload. `type` is the only required field; the
/// capture sources fill the rest, and the hub adds `id`, `tid`, `host` and the
/// echoed `bot`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    /// Source identifier ("twitch", "youtube", "youtubeshorts", ...).
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub userid: Option<String>,
    /// Message identifier; the hub allocates it when a capture sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dono_value: Option<f64>,
    /// Badge objects (API sources) or badge HTML strings (website captures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatbadges: Option<Value>,
    /// Named event string, or `true` for a Twitch USERNOTICE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatmessage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub textonly: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contentimg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatimg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_donation: Option<String>,
    /// Counter number, structured context object or string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firsttime: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lastactivity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_mod: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vip: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_img: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videoid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gift_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jewels_amount: Option<Value>,
    /// Capture tab id (number, string or array).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tid: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<bool>,
    /// Everything else the source or hub carries; never dropped.
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-join.schema.json — the first frame a relay client sends (B1).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayJoin {
    /// Room (session id) to join.
    pub join: String,
    /// Channel the client's own frames carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<i64>,
    /// Channel the client receives.
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub inn: Option<i64>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-callback.schema.json — a relay pending-call result (B1).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayCallback {
    pub callback: CallbackBody,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CallbackBody {
    /// The pending call id this result answers.
    pub get: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-reply.schema.json — operator reply from the window feed (out 3, B1).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayReply {
    /// Destination list or tab id (number, string or array).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tid: Option<Value>,
    pub response: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock_input: Option<bool>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-bot.schema.json — bot message from the window feed (out 3, B1).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayBot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tid: Option<Value>,
    pub response: String,
    pub bot: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-viewers.schema.json — viewer count frames (B1, out 4).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayViewers {
    /// "viewer_update" (single source) or "viewer_updates" (snapshot).
    pub event: String,
    /// Source type for a single update.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Count, or `{ "<source type>": count }` for a snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

// ---------------------------------------------------------------------------
// relay-control.schema.json — control snapshot, live control and ack frames.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayControl {
    #[serde(flatten)]
    pub fields: Extra,
}

// ---------------------------------------------------------------------------
// relay-giveaway.schema.json — giveaway state and request frames.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct RelayGiveaway {
    #[serde(flatten)]
    pub fields: Extra,
}

// ---------------------------------------------------------------------------
// command.schema.json — window to hub command (B3).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CommandFrame {
    /// Flag form: `{ getSettings: true }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub get_settings: Option<bool>,
    /// Command form: `cmd` names the operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
    /// Setting kind: "setting" (flag) or "textsetting" (text).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub setting_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setting: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// `setOnOffState` data: `{ value: bool }`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// `testAlert` payload (message.schema.json shape).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// Parse a raw relay frame as a [`Message`], keeping unknown fields.
pub fn message_from_json(value: &Value) -> Result<Message, serde_json::Error> {
    serde_json::from_value(value.clone())
}

/// Parse a raw relay frame as a [`RelayJoin`].
pub fn join_from_json(value: &Value) -> Result<RelayJoin, serde_json::Error> {
    serde_json::from_value(value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_keeps_unknown_fields() {
        let raw = json!({"type": "twitch", "chatname": "viewer_one", "someFutureField": 1});
        let msg = message_from_json(&raw).unwrap();
        assert_eq!(msg.kind, "twitch");
        assert_eq!(msg.chatname.as_deref(), Some("viewer_one"));
        assert_eq!(msg.extra.get("someFutureField"), Some(&json!(1)));
    }

    #[test]
    fn message_roundtrip() {
        let raw = json!({"type": "youtube", "chatmessage": "hello", "tid": 42, "bot": false});
        let msg: Message = serde_json::from_value(raw).unwrap();
        assert_eq!(msg.tid, Some(json!(42)));
        assert_eq!(msg.bot, Some(false));
    }

    #[test]
    fn join_renames_in() {
        let join: RelayJoin =
            serde_json::from_value(json!({"join": "room", "out": 3, "in": 4})).unwrap();
        assert_eq!(join.inn, Some(4));
        assert_eq!(join.out, Some(3));
    }
}
