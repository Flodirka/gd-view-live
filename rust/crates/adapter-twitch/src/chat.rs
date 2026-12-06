//! IRC lines to payloads and deletes, as the 0.2.7 API page maps them:
//! tmi.js events (`app/shared/vendor/tmi.js` 888-1199), the chat client
//! normalizers (`app/providers/twitch/chatClient.js` 381-595, 650-735), the
//! page handlers and mappers (`app/sources/websocket/twitch.js`:
//! `handleNormalized*` 2427-2530, `processMessage` 3692-4010,
//! `processUserNotice` 4029-4114, moderation deletes 1984-2025).
//!
//! The mapping does no I/O: Helix answers come in through the
//! [`Directory`], which the source fills before it maps a line
//! ([`lookups`]). Not ported here (owner decision R3, 2026-12-06): PluralMind,
//! third-party emotes (BTTV, 7TV, FFZ), the follower check, the custom
//! channel filter and the Twitch delay.

use crate::directory::{Bounded, Directory};
use crate::emotes::{self, escape_html};
use crate::irc::{complex_entries, parse_int, IrcMessage, TagValue, Tags};
use gdv_core::kit::{PayloadTexts, SettingsView};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// What one line gives the hub.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Message(Value),
    Delete(Value),
}

/// The settings the mapping reads (owner decision R3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatSettings {
    pub text_only: bool,
    pub hide_events: bool,
    pub exclude_replying_to: bool,
    pub watch_streaks: bool,
    pub member_chat_only: bool,
    pub limited_member_chat: bool,
}

impl ChatSettings {
    pub fn read(view: &SettingsView) -> Self {
        Self {
            text_only: view.flag("textonlymode"),
            hide_events: view.flag("hideevents"),
            exclude_replying_to: view.flag("excludeReplyingTo"),
            watch_streaks: view.flag("showtwitchwatchstreaks"),
            member_chat_only: view.flag("memberchatonly"),
            limited_member_chat: view.flag("limitedtwitchmemberchat"),
        }
    }
}

/// Everything a line is mapped with.
pub struct Context<'a> {
    pub settings: &'a ChatSettings,
    pub texts: &'a PayloadTexts,
    pub directory: &'a Directory,
    /// EventSub subscription types that are active: the IRC copy of their
    /// events is skipped.
    pub subscriptions: &'a HashSet<String>,
    /// The time for a line without `tmi-sent-ts`, in ms.
    pub now_ms: f64,
}

impl Context<'_> {
    pub(crate) fn text(&self, key: &str, fallback: &str) -> String {
        self.texts.get(key, fallback)
    }

    pub(crate) fn subscriber_label(&self) -> String {
        self.text("twitch-subscriber-label", "Subscriber")
    }

    /// `formatBitAmount` of a `parseInt` result (`None` prints `NaN`).
    pub(crate) fn bit_amount(&self, bits: Option<i64>) -> String {
        let unit = if bits == Some(1) {
            self.text("twitch-bit-singular", "bit")
        } else {
            self.text("twitch-bit-plural", "bits")
        };
        match bits {
            Some(bits) => format!("{bits} {unit}"),
            None => format!("NaN {unit}"),
        }
    }
}

/// The 0.2.7 list of known bot logins (`TWITCH_BOT_LOGINS`, `twitch.js` 500).
const BOT_LOGINS: &[&str] = &[
    "botrixoficial",
    "fossabot",
    "kofistreambot",
    "moobot",
    "nightbot",
    "own3d",
    "pokemoncommunitygame",
    "pretzelrocks",
    "sery_bot",
    "soundalerts",
    "streamelements",
    "streamlabs",
    "tangiabot",
    "twitchmusicid",
    "wizebot",
];

/// Display names remembered per login (`rememberTwitchDisplayName`).
const NAME_LIMIT: usize = 500;

/// A JavaScript number as JSON: whole numbers as integers, NaN as `null`.
pub fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else if value.is_finite() {
        json!(value)
    } else {
        Value::Null
    }
}

/// `String(number)` for the numbers these texts print.
fn js_number_text(value: f64) -> String {
    match js_number(value) {
        Value::Null if value.is_nan() => "NaN".into(),
        Value::Null => if value > 0.0 { "Infinity" } else { "-Infinity" }.into(),
        number => number.to_string(),
    }
}

/// `toTimestampMs` (`twitch.js` 5049) of a number.
fn timestamp_ms(value: f64) -> Option<f64> {
    let value = if value.abs() < 100_000_000_000.0 {
        value * 1000.0
    } else {
        value
    };
    (value.is_finite() && value.abs() <= 8.64e15).then(|| value.trunc())
}

/// `normalizeTwitchChannel`.
fn normalize_channel(value: &str) -> String {
    let trimmed = value.trim();
    let stripped = trimmed
        .strip_prefix('@')
        .map(|rest| rest.trim_start_matches('@'))
        .or_else(|| {
            trimmed
                .strip_prefix('#')
                .map(|rest| rest.trim_start_matches('#'))
        })
        .unwrap_or(trimmed);
    stripped.to_lowercase()
}

/// `defaultSanitize` in the page: text set as `textContent`, read as
/// `innerHTML`.
fn sanitize(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\u{a0}', "&nbsp;")
}

/// `getTwitchGifUrl` for a text message.
fn gif_url(tags: &Tags) -> String {
    let Some(raw) = tags.filled("gifs").or_else(|| tags.filled("gifs-raw")) else {
        return String::new();
    };
    // The first entry ends at a comma before `<digits>-<digits>|`.
    let next_entry = |after: &str| {
        let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
        if digits == 0 || !after[digits..].starts_with('-') {
            return false;
        }
        let rest = &after[digits + 1..];
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
        digits > 0 && rest[digits..].starts_with('|')
    };
    let first = raw
        .match_indices(',')
        .find(|(at, _)| next_entry(&raw[at + 1..]))
        .map_or(raw, |(at, _)| &raw[..at]);
    let Some(one) = first.find('|').filter(|one| *one >= 1) else {
        return String::new();
    };
    match first[one + 1..].find('|').map(|two| one + 1 + two) {
        Some(two) if two >= one + 2 => first[two + 1..].to_string(),
        _ => String::new(),
    }
}

/// A chat client payload, as far as `processMessage` reads it.
struct Normalized {
    event: String,
    chatname: String,
    /// `payload.username`, for the prefix login of a notice.
    username: Option<String>,
    user_id: Option<String>,
    contentimg: String,
    meta: Option<Map<String, Value>>,
    is_moderator: bool,
    is_owner: bool,
    is_subscriber: bool,
    timestamp: f64,
    raw_message: String,
}

/// The `badges` tag as a map (`extractBadgeMap`): a set is truthy when its
/// version is.
fn badge_map_has(message: &IrcMessage, set: &str) -> bool {
    message.badges.as_deref().is_some_and(|raw| {
        complex_entries(raw)
            .iter()
            .any(|(name, version)| name == set && version.is_some())
    })
}

/// `badgesToString` of the tmi.js badge object.
fn legacy_badges(message: &IrcMessage) -> Option<String> {
    let raw = message.badges.as_deref()?;
    Some(
        complex_entries(raw)
            .into_iter()
            .filter_map(|(name, version)| version.map(|version| format!("{name}/{version}")))
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn has_bot_badge(badges: Option<&str>) -> bool {
    badges.is_some_and(|badges| {
        badges
            .split(',')
            .any(|badge| badge.split('/').next().unwrap_or("").trim().to_lowercase() == "bot-badge")
    })
}

/// The tmi-sent-ts time of a line, else now.
fn sent_at(tags: &Tags, now_ms: f64) -> f64 {
    match tags.get("tmi-sent-ts") {
        Some(value) if value.truthy() => value.js_number(),
        _ => now_ms,
    }
}

/// The logins and user ids the mapping of `message` reads from the
/// directory: the sender, the channel and a shared-chat source channel.
pub fn lookups(message: &IrcMessage) -> (Vec<String>, Vec<String>) {
    let tags = &message.tags;
    let sender = match message.command.as_str() {
        "PRIVMSG" if message.nick() != "jtv" => message.nick().to_lowercase(),
        "USERNOTICE" if tags.text("msg-id") == Some("viewermilestone") => {
            let login = normalize_channel(tags.filled("login").unwrap_or(""));
            if login.is_empty() {
                return (Vec::new(), Vec::new());
            }
            login
        }
        _ => return (Vec::new(), Vec::new()),
    };
    let room = tags
        .get("room-id")
        .filter(|v| v.truthy())
        .map(TagValue::js_string);
    let source = tags
        .get("source-room-id")
        .filter(|v| v.truthy())
        .map(TagValue::js_string);
    let ids = match source {
        Some(source) if Some(&source) != room.as_ref() => vec![source],
        _ => Vec::new(),
    };
    (vec![sender, message.channel()], ids)
}

/// The IRC side of one source: the names it saw, for deletes.
pub struct Chat {
    names: Bounded<String>,
}

impl Default for Chat {
    fn default() -> Self {
        Self {
            names: Bounded::new(NAME_LIMIT),
        }
    }
}

impl Chat {
    /// Map one parsed line.
    pub fn line(&mut self, message: &IrcMessage, ctx: &Context) -> Option<Out> {
        match message.command.as_str() {
            "PRIVMSG" => self.privmsg(message, ctx),
            "USERNOTICE" => self.usernotice(message, ctx),
            "CLEARCHAT" => Some(self.clearchat(message)),
            "CLEARMSG" => self.clearmsg(message),
            _ => None,
        }
    }

    /// `rememberTwitchDisplayName`.
    pub fn remember(&mut self, login: &str, display_name: &str) {
        let login = login
            .strip_prefix('@')
            .unwrap_or(login)
            .trim()
            .to_lowercase();
        if !login.is_empty() && !display_name.is_empty() {
            self.names.insert(&login, display_name.to_string());
        }
    }

    /// `getRememberedTwitchDisplayName`.
    pub(crate) fn remembered(&self, login: &str) -> String {
        let normalized = login
            .strip_prefix('@')
            .unwrap_or(login)
            .trim()
            .to_lowercase();
        self.names
            .get(&normalized)
            .filter(|_| !normalized.is_empty())
            .cloned()
            .unwrap_or_else(|| login.to_string())
    }

    fn privmsg(&mut self, message: &IrcMessage, ctx: &Context) -> Option<Out> {
        let tags = &message.tags;
        let nick = message.nick();
        if nick == "jtv" {
            return host(message, ctx);
        }
        let text = message.text().unwrap_or("");
        // `_.actionMessage`: `^\u0001ACTION ([^\u0001]+)\u0001$`.
        let action = text
            .strip_prefix("\u{1}ACTION ")
            .and_then(|rest| rest.strip_suffix('\u{1}'))
            .filter(|inner| !inner.is_empty() && !inner.contains('\u{1}'));
        let cleaned = action.unwrap_or(text);
        let login = normalize_channel(nick);
        let normalized = if tags.has("bits") {
            if ctx.subscriptions.contains("channel.cheer")
                || ctx.subscriptions.contains("channel.bits.use")
            {
                return None;
            }
            Normalized {
                event: "cheer".into(),
                chatname: tags
                    .filled("display-name")
                    .map(str::to_string)
                    .or(Some(login.clone()).filter(|l| !l.is_empty()))
                    .unwrap_or_else(|| "Anonymous".into()),
                username: None,
                user_id: None,
                contentimg: String::new(),
                meta: None,
                is_moderator: false,
                is_owner: false,
                is_subscriber: false,
                timestamp: sent_at(tags, ctx.now_ms),
                raw_message: cleaned.to_string(),
            }
        } else {
            let gif = gif_url(tags);
            let meta = (!gif.is_empty()).then(|| {
                let mut meta = Map::new();
                meta.insert("gifLabel".into(), json!(cleaned));
                meta
            });
            Normalized {
                event: if action.is_some() { "action" } else { "chat" }.into(),
                chatname: tags
                    .filled("display-name")
                    .map(str::to_string)
                    .or(Some(login.clone()).filter(|l| !l.is_empty()))
                    .unwrap_or_else(|| "Twitch User".into()),
                username: None,
                user_id: tags
                    .get("user-id")
                    .filter(|v| v.truthy())
                    .map(TagValue::js_string),
                contentimg: gif,
                meta,
                is_moderator: tags.get("mod") == Some(&TagValue::Bool(true))
                    || badge_map_has(message, "moderator"),
                is_owner: badge_map_has(message, "broadcaster"),
                is_subscriber: badge_map_has(message, "subscriber"),
                timestamp: sent_at(tags, ctx.now_ms),
                raw_message: cleaned.to_string(),
            }
        };
        self.process(message, nick.to_lowercase(), normalized, ctx)
    }

    /// `processMessage` (`twitch.js` 3692-4010).
    fn process(
        &mut self,
        message: &IrcMessage,
        user: String,
        n: Normalized,
        ctx: &Context,
    ) -> Option<Out> {
        let tags = &message.tags;
        let settings = ctx.settings;
        let text = n.raw_message.as_str();
        let channel = message.channel();
        let user_info = ctx.directory.user(&user);

        // `getTwitchMessageSourceInfo`.
        let room = tags
            .get("room-id")
            .filter(|v| v.truthy())
            .map(TagValue::js_string);
        let source_room = tags
            .get("source-room-id")
            .filter(|v| v.truthy())
            .map(TagValue::js_string);
        let mut source_info = match &source_room {
            Some(source) if Some(source) != room.as_ref() => ctx.directory.user_by_id(source),
            _ => None,
        };
        if source_info.is_none() && !channel.is_empty() {
            source_info = ctx.directory.user(&channel);
        }
        let source_name = source_info
            .and_then(|info| {
                Some(info.login.clone())
                    .filter(|l| !l.is_empty())
                    .or(Some(info.display_name.clone()).filter(|d| !d.is_empty()))
            })
            .unwrap_or_else(|| channel.clone());
        let source_image = source_info
            .map(|info| info.profile_image_url.clone())
            .unwrap_or_default();

        // Subscriber, months and moderator from the badges.
        let legacy = legacy_badges(message);
        let mut mod_flag = n.is_moderator
            || n.is_owner
            || tags.get("mod") == Some(&TagValue::Bool(true))
            || tags.text("mod") == Some("true");
        let badge_list: Vec<String> = match legacy.as_deref() {
            Some(badges) if !badges.trim().is_empty() => badges
                .split(',')
                .filter_map(|badge| {
                    let mut parts = badge.split('/');
                    let set = parts.next().filter(|s| !s.is_empty())?;
                    let version = parts.next().filter(|v| !v.is_empty())?;
                    ctx.directory.badge(set, version).map(str::to_string)
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut subscriber = String::new();
        let mut subtitle = String::new();
        let months_text = |months: &str| {
            if months == "1" {
                format!("{months}-Month")
            } else {
                format!("{months}-Months")
            }
        };
        let source_badges = tags.text("source-badges").map(str::to_string);
        for badges in [legacy.clone(), source_badges.clone()]
            .into_iter()
            .flatten()
        {
            for badge in badges.split(',') {
                if subscriber.is_empty() && badge.starts_with("subscriber/") {
                    subscriber = ctx.subscriber_label();
                    if let Some(months) = badge.split('/').nth(1) {
                        if !months.is_empty() && months != "0" {
                            subtitle = months_text(months);
                        }
                    }
                } else if badge.starts_with("moderator/") || badge.starts_with("broadcaster/") {
                    mod_flag = true;
                }
            }
        }
        let subscriber_tag = tags.get("subscriber") == Some(&TagValue::Bool(true))
            || tags.text("subscriber") == Some("true");
        if subscriber.is_empty() && (subscriber_tag || n.is_subscriber) {
            subscriber = ctx.subscriber_label();
            // tmi.js turns `badge-info` into an object, so only
            // `source-badge-info` is read as text.
            let info = if message.badge_info.is_some() {
                None
            } else {
                tags.text("source-badge-info")
            };
            let months = info.and_then(|info| {
                info.split(',')
                    .find_map(|entry| entry.strip_prefix("subscriber/"))
                    .filter(|months| !months.is_empty())
            });
            if let Some(months) = months.filter(|months| *months != "0") {
                subtitle = months_text(months);
            }
        }
        let event_lower = n.event.to_lowercase();
        let subscription_notice = matches!(
            event_lower.as_str(),
            "resub"
                | "new_subscriber"
                | "subscription_gift"
                | "sub"
                | "subscribe"
                | "subgift"
                | "submysterygift"
                | "anonsubmysterygift"
                | "anonsubgift"
        );
        let membership =
            !subscriber.is_empty() && (!settings.limited_member_chat || subscription_notice);
        if settings.member_chat_only && !membership {
            return None;
        }

        let bits = tags
            .get("bits")
            .and_then(TagValue::text)
            .and_then(parse_int)
            .filter(|bits| *bits > 0);
        let has_donation = bits.map(|bits| ctx.bit_amount(Some(bits)));

        let display_name = n.chatname.clone();
        let reply = tags
            .filled("reply-parent-msg-body")
            .filter(|_| !settings.exclude_replying_to);
        self.remember(&user, &display_name);

        let mut data = Map::new();
        if !event_lower.is_empty() && event_lower != "message" && event_lower != "chat" {
            data.insert("event".into(), json!(n.event));
        }
        data.insert("chatname".into(), json!(display_name));
        data.insert("username".into(), json!(user));
        if let Some(user_id) = &n.user_id {
            data.insert("userid".into(), json!(user_id));
        }
        data.insert("contentimg".into(), json!(n.contentimg));
        let mut meta = n.meta.clone();
        if let Some(meta) = &meta {
            data.insert("meta".into(), Value::Object(meta.clone()));
        }
        data.insert(
            "chatbadges".into(),
            Value::Array(
                badge_list
                    .iter()
                    .map(|src| json!({ "type": "img", "src": src }))
                    .collect(),
            ),
        );
        data.insert("backgroundColor".into(), json!(""));
        let color = tags.filled("color").unwrap_or("");
        data.insert("textColor".into(), json!(color));
        data.insert("nameColor".into(), json!(color));

        let rendered = emotes::render(
            text,
            message.emotes.as_deref(),
            tags.get("bits").is_some_and(TagValue::truthy),
            settings.text_only,
        );
        let chatmessage = match reply {
            Some(reply) => {
                data.insert("initial".into(), json!(reply));
                data.insert("reply".into(), json!(text));
                if settings.text_only {
                    format!("{reply}: {rendered}")
                } else {
                    format!(
                        "<i><small>{}:&nbsp;</small></i> {rendered}",
                        escape_html(reply)
                    )
                }
            }
            None => rendered,
        };
        data.insert("chatmessage".into(), json!(chatmessage));
        if !n.contentimg.is_empty() {
            data.insert("chatmessage".into(), json!(""));
            let meta = meta.get_or_insert_with(Map::new);
            meta.entry("gifLabel").or_insert_with(|| json!(text));
            data.insert("meta".into(), Value::Object(meta.clone()));
        }
        data.insert(
            "membership".into(),
            json!(if membership {
                subscriber
            } else {
                String::new()
            }),
        );
        data.insert("subtitle".into(), json!(subtitle));
        data.insert("mod".into(), json!(mod_flag));
        if BOT_LOGINS.contains(&user.trim().to_lowercase().as_str())
            || has_bot_badge(legacy.as_deref())
            || has_bot_badge(source_badges.as_deref())
        {
            data.insert("bot".into(), json!(true));
        }
        // Signed out there is no avatar (owner decision R5, 2026-12-06).
        let avatar = user_info
            .map(|info| info.profile_image_url.clone())
            .unwrap_or_default();
        data.insert("chatimg".into(), json!(avatar));
        if n.timestamp != 0.0 && !n.timestamp.is_nan() {
            data.insert(
                "timestamp".into(),
                timestamp_ms(n.timestamp).map_or(Value::Null, js_number),
            );
        }
        data.insert(
            "hasDonation".into(),
            json!(has_donation.clone().unwrap_or_default()),
        );
        if has_donation.is_some() {
            let amount = tags.get("bits").map_or(f64::NAN, TagValue::js_number);
            data.insert("donoValue".into(), js_number(amount / 100.0));
            let meta = meta.get_or_insert_with(Map::new);
            meta.insert("bits".into(), js_number(amount));
            data.insert("meta".into(), Value::Object(meta.clone()));
        }
        if !source_image.is_empty() {
            data.insert("sourceImg".into(), json!(source_image));
        }
        if !source_name.is_empty() {
            data.insert("sourceName".into(), json!(source_name));
        }
        data.insert("textonly".into(), json!(settings.text_only));
        data.insert("type".into(), json!("twitch"));
        if has_donation.is_some() {
            data.insert("title".into(), json!(ctx.text("cheers", "CHEERS")));
        }
        if let Some(id) = tags.get("id").filter(|v| v.truthy()) {
            data.insert("id".into(), json!(id.js_string()));
        }
        Some(Out::Message(Value::Object(data)))
    }

    fn usernotice(&mut self, message: &IrcMessage, ctx: &Context) -> Option<Out> {
        let tags = &message.tags;
        let msg_id = tags.text("msg-id").unwrap_or("");
        let tmi_name = tags.filled("display-name").or_else(|| tags.filled("login"));
        match msg_id {
            "sub" | "resub" => self.subscription(message, tmi_name, ctx),
            "subgift" | "anonsubgift" => gift(message, msg_id == "anonsubgift", ctx),
            "raid" => raid(message, ctx),
            "viewermilestone" if tags.text("msg-param-category") == Some("watch-streak") => {
                self.watch_streak(message, ctx)
            }
            _ => None,
        }
    }

    /// tmi.js `subscription` / `resub` → `normalizeSubscription` →
    /// `handleNormalizedMembership` → `processUserNotice`.
    fn subscription(
        &mut self,
        message: &IrcMessage,
        tmi_name: Option<&str>,
        ctx: &Context,
    ) -> Option<Out> {
        let tags = &message.tags;
        let resub = tags.text("msg-id") == Some("resub");
        let subscription = if resub {
            "channel.subscription.message"
        } else {
            "channel.subscribe"
        };
        if ctx.subscriptions.contains(subscription) || ctx.settings.hide_events {
            return None;
        }
        let login = normalize_channel(tmi_name.or_else(|| tags.filled("login")).unwrap_or(""));
        let display = tags
            .filled("display-name")
            .map(str::to_string)
            .or(Some(login.clone()).filter(|l| !l.is_empty()))
            .or(tmi_name.map(str::to_string))
            .unwrap_or_else(|| "Subscriber".into());
        let fallback = format!("{display} subscribed!");
        let payload_message = sanitize(message.text().unwrap_or(&fallback));
        let notice_name = tags
            .filled("display-name")
            .map(str::to_string)
            .unwrap_or_else(|| display.clone());
        let system = tags
            .filled("system-msg")
            .map(str::to_string)
            .unwrap_or_else(|| payload_message.clone());
        let template = if resub {
            ctx.texts.format(
                "twitch-resubscribed-message",
                "{name} resubscribed",
                &[("name", &notice_name)],
            )
        } else {
            ctx.texts.format(
                "twitch-subscribed-message",
                "{name} has subscribed",
                &[("name", &notice_name)],
            )
        };
        let mut chatmessage = if ctx.texts.is_set() || system.is_empty() {
            template
        } else {
            system
        };
        if !payload_message.is_empty() {
            chatmessage = format!("{chatmessage} - {payload_message}");
        }
        notice(
            if resub { "resub" } else { "new_subscriber" },
            chatmessage,
            Some(ctx.subscriber_label()),
            notice_name,
            ctx,
        )
    }

    /// tmi.js `usernotice` for a watch streak → `normalizeWatchStreak` →
    /// `handleNormalizedWatchStreak` → `processMessage`.
    fn watch_streak(&mut self, message: &IrcMessage, ctx: &Context) -> Option<Out> {
        if !ctx.settings.watch_streaks || ctx.settings.hide_events {
            return None;
        }
        let tags = &message.tags;
        let login = normalize_channel(tags.filled("login").unwrap_or(""));
        let display = tags
            .filled("display-name")
            .map(str::to_string)
            .or(Some(login.clone()).filter(|l| !l.is_empty()))
            .unwrap_or_else(|| "Twitch Viewer".into());
        let streak = tags
            .get("msg-param-value")
            .and_then(|value| parse_int(&value.js_string()))
            .unwrap_or(0);
        let fallback = if streak > 0 {
            format!("{display} watched {streak} consecutive streams and sparked a watch streak!")
        } else {
            format!("{display} shared a watch streak!")
        };
        let notice_text = tags
            .filled("system-msg")
            .or(message.text().filter(|text| !text.is_empty()))
            .map(str::to_string)
            .unwrap_or(fallback);
        let mut meta = Map::new();
        meta.insert("streakCount".into(), json!(streak));
        meta.insert(
            "milestoneId".into(),
            json!(tags.filled("msg-param-id").unwrap_or("")),
        );
        let n = Normalized {
            event: "watch_streak".into(),
            chatname: display.clone(),
            username: Some(login.clone()),
            user_id: tags
                .get("user-id")
                .filter(|v| v.truthy())
                .map(TagValue::js_string),
            contentimg: String::new(),
            meta: Some(meta),
            is_moderator: false,
            is_owner: false,
            is_subscriber: false,
            timestamp: sent_at(tags, ctx.now_ms),
            raw_message: notice_text,
        };
        let user = n
            .username
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| display.clone())
            .to_lowercase();
        self.process(message, user, n, ctx)
    }

    /// CLEARCHAT: one user's messages (ban or timeout) or the whole chat.
    fn clearchat(&self, message: &IrcMessage) -> Out {
        match message.params.get(1) {
            Some(user) => {
                Out::Delete(json!({ "type": "twitch", "chatname": self.remembered(user) }))
            }
            None => Out::Delete(json!({ "type": "twitch" })),
        }
    }

    /// CLEARMSG: one message.
    fn clearmsg(&self, message: &IrcMessage) -> Option<Out> {
        message.params.get(1)?;
        let tags = &message.tags;
        let mut data = Map::new();
        data.insert("type".into(), json!("twitch"));
        if let Some(id) = tags
            .get("target-msg-id")
            .filter(|v| **v != TagValue::Null)
            .map(|v| v.js_string().trim().to_string())
            .filter(|id| !id.is_empty())
        {
            data.insert("id".into(), json!(id));
        }
        let chatname = self.remembered(tags.text("login").unwrap_or(""));
        if !chatname.is_empty() {
            data.insert("chatname".into(), json!(chatname));
        }
        (data.len() > 1).then_some(Out::Delete(Value::Object(data)))
    }
}

/// `processUserNotice`: the payload, pushed when it has text.
fn notice(
    event: &str,
    chatmessage: String,
    membership: Option<String>,
    chatname: String,
    ctx: &Context,
) -> Option<Out> {
    if chatmessage.is_empty() {
        return None;
    }
    let mut data = Map::new();
    data.insert("type".into(), json!("twitch"));
    data.insert("event".into(), json!(event));
    data.insert("textonly".into(), json!(ctx.settings.text_only));
    data.insert("chatmessage".into(), json!(chatmessage));
    if let Some(membership) = membership {
        data.insert("membership".into(), json!(membership));
    }
    data.insert("chatname".into(), json!(chatname));
    Some(Out::Message(Value::Object(data)))
}

/// tmi.js `subgift` / `anonsubgift` → `normalizeGift` → `processUserNotice`.
fn gift(message: &IrcMessage, anonymous: bool, ctx: &Context) -> Option<Out> {
    if ctx.subscriptions.contains("channel.subscription.gift") || ctx.settings.hide_events {
        return None;
    }
    let tags = &message.tags;
    let recipient = tags
        .filled("msg-param-recipient-display-name")
        .or_else(|| tags.filled("msg-param-recipient-user-name"));
    let gifter = if anonymous {
        "Anonymous".to_string()
    } else {
        tags.filled("display-name").unwrap_or("Viewer").to_string()
    };
    let summary = format!(
        "{gifter} gifted a sub to {}!",
        recipient.unwrap_or("undefined")
    );
    let notice_name = tags
        .filled("display-name")
        .map(str::to_string)
        .unwrap_or_else(|| gifter.clone());
    let system = tags
        .filled("system-msg")
        .map(str::to_string)
        .unwrap_or_else(|| sanitize(&summary));
    let name = if notice_name.is_empty() {
        ctx.text("someone", "Someone")
    } else {
        notice_name.clone()
    };
    let mut gift_message = ctx.texts.format(
        "twitch-gifted-a-sub-message",
        "{name} gifted a sub",
        &[("name", &name)],
    );
    if let Some(recipient) = recipient {
        gift_message = format!(
            "{gift_message} {} {recipient}",
            ctx.text("membership-to-word", "to")
        );
    }
    let chatmessage = if ctx.texts.is_set() || system.is_empty() {
        gift_message
    } else {
        system
    };
    notice(
        "subscription_gift",
        chatmessage,
        Some(ctx.subscriber_label()),
        notice_name,
        ctx,
    )
}

/// A `jtv` host line: tmi.js `hosted` → `normalizeHost` →
/// `handleNormalizedRaid` → `processUserNotice` (its default branch).
fn host(message: &IrcMessage, ctx: &Context) -> Option<Out> {
    let text = message.text().unwrap_or("");
    if ctx.settings.hide_events || !text.contains("hosting you") {
        return None;
    }
    let first = text.split(' ').next().unwrap_or("").to_lowercase();
    let name = first.strip_prefix('#').unwrap_or(&first).to_string();
    // `_.isInteger` of each word, then `~~word`.
    let count = if text.contains("hosting you for") {
        text.split(' ')
            .map(|word| {
                let word = word.trim();
                if word.is_empty() {
                    0.0
                } else {
                    word.parse::<f64>().unwrap_or(f64::NAN)
                }
            })
            .find(|number| !number.is_nan())
            .map_or(0, |number| number.trunc() as i64)
    } else {
        0
    };
    let summary = sanitize(&format!("{name} is hosting with {count} viewers!"));
    notice("host", summary, None, name, ctx)
}

/// tmi.js `raided` → `normalizeRaid` → `handleNormalizedRaid` →
/// `processUserNotice`.
fn raid(message: &IrcMessage, ctx: &Context) -> Option<Out> {
    if ctx.settings.hide_events {
        return None;
    }
    let tags = &message.tags;
    let raider = tags
        .filled("msg-param-displayName")
        .or_else(|| tags.filled("msg-param-login"));
    let viewers = tags
        .get("msg-param-viewerCount")
        .map_or(f64::NAN, TagValue::js_number);
    let summary = format!(
        "{} is raiding with {} viewers!",
        raider.unwrap_or("undefined"),
        js_number_text(viewers)
    );
    let viewers = parse_int(&js_number_text(viewers)).filter(|count| *count != 0);
    let notice_name = raider.unwrap_or("").to_string();
    let system = sanitize(&summary);
    let count = viewers.map_or_else(|| "0".to_string(), |count| count.to_string());
    let template = ctx.texts.format(
        "twitch-raid-with-viewers",
        "{name} is raiding with {viewers} viewers!",
        &[("name", &notice_name), ("viewers", &count)],
    );
    let chatmessage = if ctx.texts.is_set() || system.is_empty() {
        template
    } else {
        system
    };
    notice("raid", chatmessage, None, notice_name, ctx)
}
