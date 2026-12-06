//! EventSub notifications to payloads and deletes, as the 0.2.7 API page
//! maps them (`handleEventSubNotification`, `app/sources/websocket/twitch.js`
//! 5194-5432, with `buildHypeTrainMeta` 5063, `forwardEventSubCheer` 5113,
//! `forwardEventSubPowerUp` 5176 and `pushTwitchBanMetaEvent` 1871).
//!
//! The mapping reads the event as JavaScript does: a missing field is left
//! out, `||` falls back on any false value, and a template prints
//! `undefined` for a missing field. Not ported: the follower and subscriber
//! counts that 0.2.7 adds after a follow or a sub only once its count polls
//! ran (`follower_update`, `subscriber_update`; viewer counts are outside
//! T149), and PluralMind.

use crate::chat::{js_number, Chat, Context, Out};
use crate::irc::parse_int;
use serde_json::{json, Map, Value};

/// JavaScript truthiness of a field.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `value || fallback`.
fn or(value: Option<&Value>, fallback: Value) -> Value {
    if truthy(value) {
        value.cloned().unwrap_or(fallback)
    } else {
        fallback
    }
}

/// `String(value)`, with `undefined` for a missing field.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
        Some(other) => other.to_string(),
    }
}

/// A `formatTranslation` value: `null` and `undefined` print nothing.
fn template_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        other => js_string(other),
    }
}

/// `Number(value)`.
fn js_number_of(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(value)) => f64::from(u8::from(*value)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.0
            } else {
                text.parse().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Array(items)) => match items.as_slice() {
            [] => 0.0,
            [only] => js_number_of(Some(only)),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `parseInt(value, 10)`.
fn parse_int_of(value: Option<&Value>) -> Option<i64> {
    parse_int(&js_string(value))
}

/// Days from 1970-01-01 to a civil date (proleptic Gregorian).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `Date.parse` of the RFC 3339 times EventSub sends
/// (`2026-01-02T03:04:05.123456789Z`, or an offset): ms, or `None`.
fn parse_time(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let number = |from: usize, to: usize| -> Option<i64> {
        let part = text.get(from..to)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't')
    {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 24
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut at = 19;
    let mut millis = 0;
    if bytes.get(at) == Some(&b'.') {
        let start = at + 1;
        at = start;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        if at == start {
            return None;
        }
        let digits = &text[start..at.min(start + 3)];
        millis = format!("{digits:0<3}").parse::<i64>().ok()?;
    }
    let offset_minutes = match bytes.get(at) {
        Some(b'Z' | b'z') if at + 1 == bytes.len() => 0,
        Some(sign @ (b'+' | b'-')) if at + 6 == bytes.len() && bytes[at + 3] == b':' => {
            let minutes = number(at + 1, at + 3)? * 60 + number(at + 4, at + 6)?;
            if *sign == b'+' {
                minutes
            } else {
                -minutes
            }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
    Some((seconds * 1000 + millis) as f64)
}

/// `/^[+-]?\d+(?:\.\d+)?$/`.
fn numeric_text(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(unsigned),
    }
}

/// `toTimestampMs` (`twitch.js` 5049) of a field.
fn timestamp(value: Option<&Value>) -> Value {
    let (ms, numeric) = match value {
        Some(Value::Number(number)) => (number.as_f64(), true),
        Some(Value::String(text)) => {
            let text = text.trim();
            if numeric_text(text) {
                (text.parse::<f64>().ok(), true)
            } else {
                (parse_time(text), false)
            }
        }
        _ => (None, false),
    };
    let Some(mut ms) = ms else {
        return Value::Null;
    };
    if numeric && ms.abs() < 100_000_000_000.0 {
        ms *= 1000.0;
    }
    if ms.is_finite() && ms.abs() <= 8.64e15 {
        js_number(ms.trunc())
    } else {
        Value::Null
    }
}

/// An object built field by field; a missing source field is left out, as
/// `JSON.stringify` drops `undefined`.
#[derive(Default)]
struct Fields(Map<String, Value>);

impl Fields {
    fn set(mut self, key: &str, value: Value) -> Self {
        self.0.insert(key.into(), value);
        self
    }

    fn copy(mut self, key: &str, value: Option<&Value>) -> Self {
        if let Some(value) = value {
            self.0.insert(key.into(), value.clone());
        }
        self
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn twitch() -> Fields {
    Fields::default().set("type", json!("twitch"))
}

/// The logins a notification needs from Helix before it is mapped.
pub fn lookups(payload: &Value) -> Vec<String> {
    let kind = payload
        .pointer("/subscription/type")
        .and_then(Value::as_str);
    if kind != Some("channel.ban") {
        return Vec::new();
    }
    let login = normalize_login(payload.pointer("/event/user_login"));
    if login.is_empty() {
        Vec::new()
    } else {
        vec![login]
    }
}

/// `normalizeTwitchLogin`.
fn normalize_login(value: Option<&Value>) -> String {
    if !truthy(value) {
        return String::new();
    }
    let text = js_string(value);
    text.strip_prefix('@')
        .unwrap_or(&text)
        .trim()
        .to_lowercase()
}

/// One EventSub `notification` payload (`{subscription, event}`).
pub fn notification(payload: &Value, ctx: &Context, chat: &Chat) -> Vec<Out> {
    let Some(subscription) = payload.get("subscription").filter(|s| s.is_object()) else {
        return Vec::new();
    };
    let event = payload.get("event");
    let kind = subscription
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let event_type = event.and_then(|e| e.get("type")).and_then(Value::as_str);
    let donation =
        kind == "channel.cheer" || (kind == "channel.bits.use" && event_type == Some("cheer"));
    if ctx.settings.hide_events && !donation {
        return Vec::new();
    }
    // Every handled type reads the event; 0.2.7 throws without one.
    let Some(event) = event.filter(|e| e.is_object()) else {
        return Vec::new();
    };
    let field = |key: &str| event.get(key);
    let text_only = json!(ctx.settings.text_only);
    let message = match kind {
        "channel.follow" => twitch()
            .set("event", json!("new_follower"))
            .set(
                "chatmessage",
                json!(ctx.texts.format(
                    "twitch-started-following-message",
                    "{name} has started following",
                    &[("name", &template_value(field("user_name")))],
                )),
            )
            .copy("chatname", field("user_name"))
            .copy("userid", field("user_id"))
            .set("timestamp", timestamp(field("followed_at")))
            .set(
                "meta",
                Fields::default()
                    .copy("userId", field("user_id"))
                    .set("followedAt", timestamp(field("followed_at")))
                    .done(),
            )
            .set("textonly", text_only),
        "channel.subscribe" => {
            let name = template_value(field("user_name"));
            let chatmessage = if truthy(field("tier")) {
                ctx.texts.format(
                    "twitch-subscribed-at-tier-message",
                    "{name} has subscribed at tier {tier}",
                    &[("name", &name), ("tier", &template_value(field("tier")))],
                )
            } else {
                ctx.texts.format(
                    "twitch-subscribed-message",
                    "{name} has subscribed",
                    &[("name", &name)],
                )
            };
            twitch()
                .set("event", json!("new_subscriber"))
                .set("membership", json!(ctx.subscriber_label()))
                .set("chatmessage", json!(chatmessage))
                .copy("chatname", field("user_name"))
                .copy("userid", field("user_id"))
                .copy("tier", field("tier"))
                .copy("isGift", field("is_gift"))
                .set(
                    "meta",
                    Fields::default()
                        .copy("userId", field("user_id"))
                        .copy("tier", field("tier"))
                        .copy("isGift", field("is_gift"))
                        .done(),
                )
                .set("textonly", text_only)
        }
        "channel.subscription.message" => {
            let text = field("message").and_then(|m| m.get("text"));
            let chatmessage = if truthy(text) {
                text.cloned().unwrap_or_default()
            } else {
                json!(ctx.texts.format(
                    "twitch-resubscribed-message",
                    "{name} resubscribed",
                    &[("name", &template_value(field("user_name")))],
                ))
            };
            twitch()
                .set("event", json!("resub"))
                .set("membership", json!(ctx.subscriber_label()))
                .copy("chatname", field("user_name"))
                .copy("userid", field("user_id"))
                .set("chatmessage", chatmessage)
                .set(
                    "meta",
                    Fields::default()
                        .copy("userId", field("user_id"))
                        .copy("tier", field("tier"))
                        .copy("streakMonths", field("streak_months"))
                        .copy("cumulativeMonths", field("cumulative_months"))
                        .done(),
                )
                .set("textonly", text_only)
        }
        "channel.subscription.gift" => twitch()
            .set("event", json!("subscription_gift"))
            .set("membership", json!(ctx.subscriber_label()))
            .copy("chatname", field("user_name"))
            .set(
                "chatmessage",
                json!(ctx.texts.format(
                    "twitch-gifted-subs-message",
                    "{name} has gifted {total} tier {tier} subs!",
                    &[
                        ("name", &template_value(field("user_name"))),
                        ("total", &template_value(field("total"))),
                        ("tier", &template_value(field("tier"))),
                    ],
                )),
            )
            .copy("userid", field("user_id"))
            .copy("total", field("total"))
            .copy("tier", field("tier"))
            .set(
                "meta",
                Fields::default()
                    .copy("userId", field("user_id"))
                    .copy("total", field("total"))
                    .copy("tier", field("tier"))
                    .done(),
            )
            .set("textonly", text_only),
        "channel.cheer" => cheer(event, ctx),
        "channel.bits.use" => match event_type {
            Some("cheer") => cheer(event, ctx),
            Some("power_up" | "custom_power_up") => power_up(event, ctx),
            _ => return Vec::new(),
        },
        "channel.channel_points_custom_reward_redemption.add" => {
            let Some(reward) = field("reward").filter(|r| !r.is_null()) else {
                return Vec::new();
            };
            let user_input = or(field("user_input"), json!(""));
            let mut text = format!(
                "{} redeemed {} ({} points)",
                js_string(field("user_name")),
                js_string(reward.get("title")),
                js_string(reward.get("cost")),
            );
            if truthy(Some(&user_input)) {
                text.push_str(&format!(": {}", js_string(Some(&user_input))));
            }
            twitch()
                .set("event", json!("reward"))
                .copy("chatname", field("user_name"))
                .copy("userid", field("user_id"))
                .set("chatmessage", json!(text))
                .set("timestamp", timestamp(field("redeemed_at")))
                .set(
                    "meta",
                    Fields::default()
                        .copy("userId", field("user_id"))
                        .copy("rewardId", reward.get("id"))
                        .copy("rewardTitle", reward.get("title"))
                        .copy("cost", reward.get("cost"))
                        .copy("prompt", reward.get("prompt"))
                        .set("userInput", user_input)
                        .copy("backgroundColor", reward.get("background_color"))
                        .copy("redemptionId", field("id"))
                        .copy("status", field("status"))
                        .set("alias", json!("channel_points"))
                        .done(),
                )
                .set("textonly", text_only)
        }
        "channel.raid" => twitch()
            .set("event", json!("raid"))
            .copy("chatname", field("from_broadcaster_user_name"))
            .copy("userid", field("from_broadcaster_user_id"))
            .set(
                "chatmessage",
                json!(ctx.texts.format(
                    "twitch-raiding-with-viewers",
                    "Raiding with {viewers} viewers!",
                    &[("viewers", &template_value(field("viewers")))],
                )),
            )
            .set(
                "meta",
                Fields::default()
                    .copy("fromId", field("from_broadcaster_user_id"))
                    .copy("fromLogin", field("from_broadcaster_user_login"))
                    .copy("viewers", field("viewers"))
                    .done(),
            )
            .set("textonly", text_only),
        "channel.ban" => return ban(event, ctx, chat),
        "stream.online" => twitch().set("event", json!("stream_online")).set(
            "meta",
            json!({ "startedAt": timestamp(field("started_at")) }),
        ),
        "stream.offline" => twitch()
            .set("event", json!("stream_offline"))
            .set("meta", json!({})),
        "channel.ad_break.begin" => twitch()
            .set("event", json!("ad_break"))
            .set(
                "chatmessage",
                json!(format!(
                    "Ad break started ({}s)",
                    js_string(field("duration_seconds"))
                )),
            )
            .set(
                "meta",
                Fields::default()
                    .copy("duration", field("duration_seconds"))
                    .copy("isAutomatic", field("is_automatic"))
                    .copy("requester", field("requester_login"))
                    .done(),
            ),
        "channel.hype_train.begin" | "channel.hype_train.progress" | "channel.hype_train.end" => {
            twitch()
                .set("event", json!("hype_train"))
                .set("meta", hype_train(event, kind))
        }
        _ => return Vec::new(),
    };
    vec![Out::Message(message.done())]
}

/// `forwardEventSubCheer`.
fn cheer(event: &Value, ctx: &Context) -> Fields {
    let field = |key: &str| event.get(key);
    let message = match field("message") {
        Some(Value::String(text)) => text.clone(),
        Some(message) => message
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        None => String::new(),
    };
    twitch()
        .set("event", json!("cheer"))
        .set("chatname", or(field("user_name"), json!("Anonymous")))
        .set("chatimg", json!(""))
        .copy("userid", field("user_id"))
        .copy("bits", field("bits"))
        .set("chatmessage", json!(message))
        .set(
            "hasDonation",
            json!(ctx.bit_amount(parse_int_of(field("bits")))),
        )
        .set("donoValue", js_number(js_number_of(field("bits")) / 100.0))
        .set(
            "meta",
            Fields::default()
                .copy("userId", field("user_id"))
                .copy("bits", field("bits"))
                .done(),
        )
        .set("title", json!(ctx.text("cheers", "CHEERS")))
        .set("textonly", json!(ctx.settings.text_only))
}

/// `forwardEventSubPowerUp` with `buildPowerUpMeta`.
fn power_up(event: &Value, ctx: &Context) -> Fields {
    let field = |key: &str| event.get(key);
    let mut power_up = Fields::default().set("type", or(field("type"), json!("power_up")));
    if truthy(field("custom_power_up")) {
        let custom = &event["custom_power_up"];
        power_up = power_up
            .set("title", or(custom.get("title"), json!("")))
            .set("rewardId", or(custom.get("reward_id"), json!("")));
    } else if truthy(field("power_up")) {
        let detail = &event["power_up"];
        power_up = power_up.set("powerUpType", or(detail.get("type"), json!("")));
        if truthy(detail.get("emote")) {
            let emote = &detail["emote"];
            power_up = power_up.set(
                "emote",
                json!({
                    "id": or(emote.get("id"), json!("")),
                    "name": or(emote.get("name"), json!("")),
                }),
            );
        }
        if truthy(detail.get("message_effect_id")) {
            power_up = power_up.copy("messageEffectId", detail.get("message_effect_id"));
        }
    }
    let text = match field("message") {
        Some(Value::String(text)) => text.as_str(),
        Some(message) => message.get("text").and_then(Value::as_str).unwrap_or(""),
        None => "",
    };
    if !text.is_empty() {
        power_up = power_up.set("messageText", json!(text));
    }
    twitch()
        .set("event", json!("powerup"))
        .set("chatname", or(field("user_name"), json!("Someone")))
        .copy("userid", field("user_id"))
        .set("chatmessage", json!(""))
        .set(
            "meta",
            Fields::default()
                .copy("userId", field("user_id"))
                .set("userLogin", or(field("user_login"), json!("")))
                .set("bits", json!(parse_int_of(field("bits")).unwrap_or(0)))
                .set("powerUp", power_up.done())
                .done(),
        )
        .set("textonly", json!(ctx.settings.text_only))
}

/// `channel.ban`: the user's messages go, then `user_banned`
/// (`pushTwitchBanMetaEvent`).
fn ban(event: &Value, ctx: &Context, chat: &Chat) -> Vec<Out> {
    let field = |key: &str| event.get(key);
    let delete = if truthy(field("user_name")) {
        twitch().copy("chatname", field("user_name"))
    } else {
        twitch().copy("chatname", field("user_login"))
    }
    .done();
    let login = normalize_login(field("user_login"));
    // `details.displayName || getRememberedTwitchDisplayName(login) || login`.
    let display_name = if truthy(field("user_name")) {
        field("user_name").cloned().unwrap_or_default()
    } else {
        json!(chat.remembered(&login))
    };
    let banned_at = timestamp(field("banned_at"));
    let ends_at_known = truthy(field("ends_at"));
    let mut duration: Option<i64> = None;
    if truthy(field("banned_at")) && ends_at_known {
        let start = field("banned_at")
            .and_then(Value::as_str)
            .and_then(parse_time);
        let end = field("ends_at")
            .and_then(Value::as_str)
            .and_then(parse_time);
        if let (Some(start), Some(end)) = (start, end) {
            if end > start {
                duration = Some(((end - start) / 1000.0).round() as i64);
            }
        }
    }
    let permanent =
        field("is_permanent") == Some(&Value::Bool(true)) || (duration.is_none() && !ends_at_known);
    let mut meta = Fields::default()
        .set("platform", json!("twitch"))
        .set(
            "action",
            json!(if duration.is_some() || ends_at_known {
                "timeout"
            } else {
                "ban"
            }),
        )
        .set("username", json!(login))
        .set("displayName", or(Some(&display_name), json!(login)))
        .set("userId", or(field("user_id"), json!("")))
        .set("avatarUrl", json!(""))
        .set(
            "profileUrl",
            json!(if login.is_empty() {
                String::new()
            } else {
                format!("https://www.twitch.tv/{login}")
            }),
        )
        .set(
            "moderator",
            or(
                field("moderator_user_name"),
                or(field("moderator_user_login"), json!("")),
            ),
        )
        .set("moderatorId", or(field("moderator_user_id"), json!("")))
        .set("reason", or(field("reason"), json!("")))
        .set("durationSeconds", json!(duration))
        .set("permanent", json!(permanent))
        .set("bannedAt", banned_at)
        .set("endsAt", timestamp(field("ends_at")))
        .done();
    if let Some(user) = (!login.is_empty())
        .then(|| ctx.directory.user(&login))
        .flatten()
    {
        if !truthy(meta.get("userId")) {
            meta["userId"] = json!(user.id);
        }
        meta["avatarUrl"] = json!(user.profile_image_url);
        if !truthy(field("user_name")) && !user.display_name.is_empty() {
            meta["displayName"] = json!(user.display_name);
        }
    }
    vec![
        Out::Delete(delete),
        Out::Message(
            twitch()
                .set("event", json!("user_banned"))
                .set("meta", meta)
                .done(),
        ),
    ]
}

/// `normalizeHypeTrainNumber`.
fn hype_number(value: Option<&Value>) -> Value {
    let number = js_number_of(value);
    if number.is_finite() {
        js_number(number)
    } else {
        Value::Null
    }
}

/// `normalizeHypeTrainContribution`.
fn contribution(value: Option<&Value>) -> Value {
    let Some(value) = value.filter(|v| v.is_object() || v.is_array()) else {
        return Value::Null;
    };
    json!({
        "userId": or(value.get("user_id"), json!("")),
        "userLogin": or(value.get("user_login"), json!("")),
        "userName": or(value.get("user_name"), json!("")),
        "type": or(value.get("type"), json!("")),
        "total": hype_number(value.get("total")),
    })
}

/// `buildHypeTrainMeta`.
fn hype_train(event: &Value, kind: &str) -> Value {
    let field = |key: &str| event.get(key);
    let phase = match kind {
        "channel.hype_train.begin" => "begin",
        "channel.hype_train.end" => "end",
        _ => "progress",
    };
    let top: Vec<Value> = field("top_contributions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| contribution(Some(item)))
        .filter(|item| !item.is_null())
        .collect();
    json!({
        "phase": phase,
        "id": or(field("id"), json!("")),
        "broadcasterUserId": or(field("broadcaster_user_id"), json!("")),
        "broadcasterUserLogin": or(field("broadcaster_user_login"), json!("")),
        "broadcasterUserName": or(field("broadcaster_user_name"), json!("")),
        "total": hype_number(field("total")),
        "progress": hype_number(field("progress")),
        "goal": hype_number(field("goal")),
        "level": hype_number(field("level")),
        "topContributions": top,
        "lastContribution": contribution(field("last_contribution")),
        "sharedTrainParticipants": field("shared_train_participants")
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([])),
        "startedAt": timestamp(field("started_at")),
        "expiresAt": timestamp(field("expires_at")),
        "endedAt": timestamp(field("ended_at")),
        "cooldownEndsAt": timestamp(field("cooldown_ends_at")),
        "isSharedTrain": field("is_shared_train") == Some(&Value::Bool(true)),
        "trainType": or(field("type"), json!("regular")),
        "allTimeHighLevel": hype_number(field("all_time_high_level")),
        "allTimeHighTotal": hype_number(field("all_time_high_total")),
        "eventSubType": kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eventsub_times_read_as_date_parse_reads_them() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(
            parse_time("2023-11-14T22:13:20.123456789Z"),
            Some(1_700_000_000_123.0)
        );
        assert_eq!(
            parse_time("2023-11-14T23:13:20+01:00"),
            Some(1_700_000_000_000.0)
        );
        assert_eq!(parse_time("not a time"), None);
        assert_eq!(
            timestamp(Some(&json!("1700000000"))),
            json!(1_700_000_000_000_i64)
        );
        assert_eq!(timestamp(Some(&json!(""))), Value::Null);
        assert_eq!(timestamp(None), Value::Null);
    }
}
