//! One `liveChatMessage` item to the payloads 0.2.7 sends for it
//! (`processLiveChatResponseData` and the `process*` functions of
//! `app/sources/websocket/youtube.html` 4504-4800, 7109-7790, 8131-8200),
//! with the same fields and `type` values. Pure: the source decides which
//! items are new.

use crate::stickers::Stickers;
use gdv_core::htmltag::escape_html;
use gdv_core::kit::{PayloadTexts, SettingsView};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

const OWNER: &str = "👑";
const MODERATOR: &str = "🛡️";
const MEMBER: &str = "⭐";
const MOD_COLOR: &str = "#5e84f1";
const MEMBER_COLOR: &str = "#107516";

/// The settings the mapping reads, once per batch.
#[derive(Debug, Clone, Default)]
pub struct ChatSettings {
    pub text_only: bool,
    pub no_sub_color: bool,
    pub member_chat_only: bool,
    pub limited_member_chat: bool,
}

impl ChatSettings {
    pub fn read(settings: &SettingsView) -> Self {
        Self {
            text_only: settings.flag("textonlymode"),
            no_sub_color: settings.flag("nosubcolor"),
            member_chat_only: settings.flag("memberchatonly"),
            limited_member_chat: settings.flag("limitedyoutubememberchat"),
        }
    }
}

pub struct Context<'a> {
    pub settings: &'a ChatSettings,
    pub texts: &'a PayloadTexts,
    /// `youtubeshorts` instead of `youtube`.
    pub shorts: bool,
    pub video_id: &'a str,
    /// Super Sticker images; empty when the source has no list.
    pub stickers: &'a Stickers,
}

impl Context<'_> {
    fn kind(&self) -> &'static str {
        if self.shorts {
            crate::TYPE_SHORTS
        } else {
            crate::TYPE
        }
    }

    /// `escapeHtml`: the text as it is in text-only mode.
    fn escape(&self, text: &str) -> String {
        if self.settings.text_only {
            text.to_string()
        } else {
            escape_html(text)
        }
    }

    /// `chooseTranslatedAlertText`: the app's text when the app set texts,
    /// else YouTube's text, else the fallback.
    fn alert_text(&self, own: String, youtube: &str) -> String {
        if self.texts.is_set() || youtube.is_empty() {
            own
        } else {
            youtube.to_string()
        }
    }
}

/// What one item becomes.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Message(Value),
    Delete(Value),
}

/// The canonical type name of an item (`normalizeLiveChatType`,
/// `youtube.html` 3649-3671): the stream answers in upper snake case.
pub fn item_type(item: &Value) -> String {
    let raw = item
        .pointer("/snippet/type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !raw.contains('_') {
        return raw.to_string();
    }
    let mut out = String::new();
    for (index, word) in raw.split('_').enumerate() {
        let word = word.to_ascii_lowercase();
        if index == 0 {
            out.push_str(&word);
        } else if let Some(first) = word.chars().next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(&word[first.len_utf8()..]);
        }
    }
    out
}

fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn flag(value: &Value, pointer: &str) -> bool {
    value
        .pointer(pointer)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The author of an item, as the page reads `authorDetails`.
struct Author<'a> {
    name: String,
    channel_id: &'a str,
    image: &'a str,
    owner: bool,
    moderator: bool,
    sponsor: bool,
}

impl<'a> Author<'a> {
    fn of(item: &'a Value) -> Self {
        Self {
            name: text(item, "/authorDetails/displayName")
                .trim_start_matches('@')
                .to_string(),
            channel_id: text(item, "/authorDetails/channelId"),
            image: text(item, "/authorDetails/profileImageUrl"),
            owner: flag(item, "/authorDetails/isChatOwner"),
            moderator: flag(item, "/authorDetails/isChatModerator"),
            sponsor: flag(item, "/authorDetails/isChatSponsor"),
        }
    }

    /// Owner, moderator and member marks of the paid events, in that order.
    fn marks(&self) -> Vec<&'static str> {
        let mut marks = Vec::new();
        if self.owner {
            marks.push(OWNER);
        }
        if self.moderator {
            marks.push(MODERATOR);
        }
        if self.sponsor {
            marks.push(MEMBER);
        }
        marks
    }
}

fn badges(marks: &[&str]) -> Value {
    if marks.is_empty() {
        return json!("");
    }
    Value::Array(
        marks
            .iter()
            .map(|mark| json!({ "type": "text", "text": mark }))
            .collect(),
    )
}

fn message_meta(item: &Value) -> Option<Value> {
    item.get("id")
        .and_then(Value::as_str)
        .map(|id| json!({ "messageId": id }))
}

/// The fields every event payload shares, in the page's order.
fn event_payload(ctx: &Context, author: &Author, fields: &[(&str, Value)]) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("chatname".into(), json!(author.name));
    payload.insert("userid".into(), json!(author.channel_id));
    for (key, value) in fields {
        payload.insert((*key).into(), value.clone());
    }
    payload.insert("chatimg".into(), json!(author.image));
    payload.insert("videoid".into(), json!(ctx.video_id));
    payload.insert("type".into(), json!(ctx.kind()));
    payload.insert("textonly".into(), json!(ctx.settings.text_only));
    payload
}

/// `preserveKnownModerator`: a moderator's event keeps `mod`.
fn keep_moderator(mut payload: Map<String, Value>, author: &Author) -> Map<String, Value> {
    if author.moderator {
        payload.insert("mod".into(), json!(true));
    }
    payload
}

fn with_meta(mut payload: Map<String, Value>, item: &Value) -> Value {
    if let Some(meta) = message_meta(item) {
        payload.insert("meta".into(), meta);
    }
    Value::Object(payload)
}

/// Which items are new (`processLiveChatResponseData`, `youtube.html`
/// 4556-4560): an item newer than the last one taken, or one at the same
/// time with an id not taken yet. An item with no author that is not a ban
/// is not taken and does not move the start point.
#[derive(Debug, Default)]
pub struct NewItems {
    last: Option<(i64, HashSet<String>)>,
}

impl NewItems {
    pub fn take(&mut self, item: &Value) -> bool {
        let banned = item.pointer("/snippet/userBannedDetails").is_some()
            || item_type(item) == "userBannedEvent";
        if item.get("authorDetails").is_none() && !banned {
            return false;
        }
        let Some(time) = item
            .pointer("/snippet/publishedAt")
            .and_then(Value::as_str)
            .and_then(gdv_core::time::parse_rfc3339_ms)
        else {
            return false;
        };
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        match &mut self.last {
            Some((last, _)) if time < *last => false,
            Some((last, ids)) if time == *last => !id.is_empty() && ids.insert(id.to_string()),
            _ => {
                self.last = Some((time, HashSet::from([id.to_string()])));
                true
            }
        }
    }
}

/// Every payload of one item, in the page's order: a deletion, a ban, the
/// chat line, then the item's event.
pub fn map(item: &Value, ctx: &Context) -> Vec<Out> {
    let kind = item_type(item);
    let snippet = &item["snippet"];
    let deleted = snippet
        .get("messageDeletedDetails")
        .or_else(|| snippet.get("messageRetractedDetails"));
    if deleted.is_some()
        || matches!(
            kind.as_str(),
            "messageDeletedEvent" | "messageRetractedEvent" | "tombstone"
        )
    {
        let details = deleted.cloned().unwrap_or(Value::Null);
        let id = [
            text(&details, "/deletedMessageId"),
            text(&details, "/retractedMessageId"),
        ]
        .into_iter()
        .find(|id| !id.is_empty())
        .or_else(|| (kind == "tombstone").then(|| text(item, "/id")))
        .unwrap_or_default();
        // The event author can be the moderator: never the deletion target.
        if id.is_empty() {
            return Vec::new();
        }
        return vec![Out::Delete(
            json!({ "type": ctx.kind(), "meta": { "messageId": id } }),
        )];
    }
    static NO_DETAILS: Value = Value::Null;
    let banned = snippet
        .get("userBannedDetails")
        .or_else(|| (kind == "userBannedEvent").then_some(&NO_DETAILS));
    if item.get("authorDetails").is_none() && banned.is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(details) = banned {
        out.extend(user_banned(item, details, ctx));
    }
    if item.get("authorDetails").is_none() {
        return out;
    }
    let author = Author::of(item);
    let gift_details = snippet.get("giftDetails");
    let special = banned.is_some()
        || gift_details.is_some()
        || snippet.get("superChatDetails").is_some()
        || matches!(
            kind.as_str(),
            "userBannedEvent"
                | "giftEvent"
                | "giftMembershipReceivedEvent"
                | "newSponsorEvent"
                | "membershipGiftingEvent"
                | "memberMilestoneChatEvent"
                | "superStickerEvent"
        );
    if !special {
        out.extend(chat_line(item, &author, ctx).map(Out::Message));
    }
    let event = match kind.as_str() {
        "giftMembershipReceivedEvent" => snippet
            .get("giftMembershipReceivedDetails")
            .map(|details| gift_received(item, details, &author, ctx)),
        "newSponsorEvent" => snippet
            .get("newSponsorDetails")
            .map(|details| new_sponsor(item, details, &author, ctx)),
        "membershipGiftingEvent" => snippet
            .get("membershipGiftingDetails")
            .map(|details| gift_purchase(item, details, &author, ctx)),
        "memberMilestoneChatEvent" => snippet
            .get("memberMilestoneChatDetails")
            .map(|details| milestone(item, details, &author, ctx)),
        "superStickerEvent" => snippet
            .get("superStickerDetails")
            .map(|details| super_sticker(item, details, &author, ctx)),
        _ => None,
    };
    out.extend(event.map(Out::Message));
    if kind == "giftEvent" || gift_details.is_some() {
        let details = gift_details.unwrap_or(&Value::Null);
        out.push(Out::Message(gift(item, details, &author, ctx)));
    }
    if let Some(details) = snippet.get("superChatDetails") {
        out.push(Out::Message(super_chat(item, details, &author, ctx)));
    }
    out
}

/// A chat line (`processMessage`, `youtube.html` 7109-7290).
fn chat_line(item: &Value, author: &Author, ctx: &Context) -> Option<Value> {
    let settings = ctx.settings;
    if settings.member_chat_only && !author.sponsor {
        return None;
    }
    let display = text(item, "/snippet/displayMessage");
    let typed = text(item, "/snippet/textMessageDetails/messageText");
    let message = if display.is_empty() { typed } else { display };
    let chatmessage = if settings.text_only {
        if typed.trim().is_empty() {
            message.to_string()
        } else {
            typed.to_string()
        }
    } else {
        escape_html(message)
    };
    if chatmessage.is_empty() {
        return None;
    }
    let mut marks = Vec::new();
    let mut name_color = "";
    if author.owner {
        marks.push(OWNER);
    }
    if author.moderator {
        marks.push(MODERATOR);
        if !settings.no_sub_color {
            name_color = MOD_COLOR;
        }
    }
    if author.sponsor {
        marks.push(MEMBER);
        if !settings.no_sub_color && name_color.is_empty() {
            name_color = MEMBER_COLOR;
        }
    }
    let membership = if author.sponsor && !settings.limited_member_chat {
        "member"
    } else {
        ""
    };
    let mut payload = Map::new();
    for (key, value) in [
        ("chatname", json!(author.name)),
        ("chatbadges", badges(&marks)),
        ("userid", json!(author.channel_id)),
        ("nameColor", json!(name_color)),
        ("backgroundColor", json!("")),
        ("textColor", json!("")),
        ("chatmessage", json!(chatmessage)),
        ("chatimg", json!(author.image)),
        ("hasDonation", json!("")),
        ("videoid", json!(ctx.video_id)),
        ("membership", json!(membership)),
        ("mod", json!(author.moderator)),
        ("type", json!(ctx.kind())),
        ("textonly", json!(settings.text_only)),
    ] {
        payload.insert(key.into(), value);
    }
    Some(with_meta(payload, item))
}

/// `processSuperChat`, `youtube.html` 7294-7342.
fn super_chat(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let payload = event_payload(
        ctx,
        author,
        &[
            ("chatbadges", badges(&author.marks())),
            ("backgroundColor", json!("")),
            ("textColor", json!("#111")),
            ("chatmessage", json!(text(details, "/userComment"))),
            ("hasDonation", json!(text(details, "/amountDisplayString"))),
            ("membership", json!("")),
            ("event", json!("superchat")),
        ],
    );
    with_meta(keep_moderator(payload, author), item)
}

/// `processSuperSticker`, `youtube.html` 8131-8200. A sticker with an
/// image in the list has no text; one without shows its text.
fn super_sticker(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let display = text(item, "/snippet/displayMessage");
    // The display text ends with `: "message"` when the viewer wrote one.
    let message = display
        .rfind(": \"")
        .filter(|_| display.ends_with('"') && display.len() > 1)
        .map(|at| &display[at + 3..display.len() - 1])
        .filter(|message| !message.is_empty())
        .unwrap_or(display);
    let alt = text(details, "/superStickerMetadata/altText");
    let fallback = ctx.texts.get("super-sticker-text", "Super Sticker");
    let shown = [message, alt]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or(fallback);
    let image = ctx
        .stickers
        .get(text(details, "/superStickerMetadata/stickerId"))
        .map(String::as_str)
        .unwrap_or_default();
    let chatmessage = if image.is_empty() {
        ctx.escape(&shown)
    } else {
        String::new()
    };
    let mut payload = event_payload(
        ctx,
        author,
        &[
            ("chatbadges", badges(&author.marks())),
            ("backgroundColor", json!("")),
            ("textColor", json!("#111")),
            ("chatmessage", json!(chatmessage)),
            ("contentimg", json!(image)),
            ("hasDonation", json!(text(details, "/amountDisplayString"))),
            ("membership", json!("")),
            ("event", json!("supersticker")),
        ],
    );
    payload.insert("chatname".into(), json!(ctx.escape(&author.name)));
    with_meta(keep_moderator(payload, author), item)
}

/// `parseYouTubeGiftInteger`: a whole number, at least 0; a text may have
/// thousands commas.
fn gift_count(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_f64().map(|number| number.max(0.0) as u64),
        Value::String(text) => {
            let text = text.replace(',', "");
            let text = text.trim();
            let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
            let end = digits
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(digits.len());
            let number: u64 = digits[..end].parse().ok()?;
            Some(if text.starts_with('-') { 0 } else { number })
        }
        _ => None,
    }
}

/// A jewels gift (`processYouTubeGift`, `youtube.html` 7343-7415).
fn gift(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let (name, alt, url) = (
        text(details, "/giftName"),
        text(details, "/altText"),
        text(details, "/giftUrl"),
    );
    let label = [name, alt]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| ctx.texts.get("youtube-gift-label", "Gift"));
    let jewels = details
        .get("jewelsAmount")
        .and_then(gift_count)
        .filter(|jewels| *jewels > 0);
    let jewel_text = jewels.map(|jewels| format!("{jewels} Jewels"));
    let sent = ctx.texts.get("youtube-gift-sent-message", "sent a gift");
    let own = match &jewel_text {
        Some(jewel_text) => format!("{sent}: {label} ({jewel_text})"),
        None => format!("{sent}: {label}"),
    };
    let message = ctx.alert_text(own, text(item, "/snippet/displayMessage"));
    let marks = author.marks();
    let mut youtube_gift = Map::new();
    for (key, value) in [("giftName", name), ("altText", alt)] {
        if !value.is_empty() {
            youtube_gift.insert(key.into(), json!(value));
        }
    }
    if let Some(jewels) = jewels {
        youtube_gift.insert("jewelsAmount".into(), json!(jewels));
    }
    if !url.is_empty() {
        youtube_gift.insert("giftUrl".into(), json!(url));
    }
    let mut meta = json!({ "youtubeGift": youtube_gift });
    if let Some(id) = item.get("id").and_then(Value::as_str) {
        meta["messageId"] = json!(id);
    }
    let mut payload = event_payload(
        ctx,
        author,
        &[
            (
                "chatbadges",
                if marks.is_empty() {
                    badges(&["🎁"])
                } else {
                    badges(&marks)
                },
            ),
            ("backgroundColor", json!("")),
            ("textColor", json!("#111")),
            ("chatmessage", json!(ctx.escape(&message))),
            (
                "hasDonation",
                json!(jewel_text.unwrap_or_else(|| "1 YouTube Gift".into())),
            ),
            ("membership", json!("")),
            ("subtitle", json!(label)),
            ("event", json!("jeweldonation")),
            ("meta", meta),
        ],
    );
    payload.insert("chatname".into(), json!(ctx.escape(&author.name)));
    if !url.is_empty() {
        payload.insert("contentimg".into(), json!(url));
    }
    Value::Object(keep_moderator(payload, author))
}

/// The shared form of the membership events: name escaped, member color.
#[allow(clippy::too_many_arguments)]
fn membership_event(
    item: &Value,
    author: &Author,
    ctx: &Context,
    marks: &[&str],
    colored: bool,
    message: &str,
    membership: &str,
    subtitle: &str,
    event: &str,
) -> Map<String, Value> {
    let color = if colored && !ctx.settings.no_sub_color {
        MEMBER_COLOR
    } else {
        ""
    };
    let mut payload = event_payload(
        ctx,
        author,
        &[
            ("chatbadges", badges(marks)),
            ("nameColor", json!(color)),
            ("backgroundColor", json!("")),
            ("textColor", json!("")),
            ("chatmessage", json!(ctx.escape(message))),
            ("hasDonation", json!("")),
            ("membership", json!(membership)),
            ("subtitle", json!(subtitle)),
            ("event", json!(event)),
        ],
    );
    payload.insert("chatname".into(), json!(ctx.escape(&author.name)));
    if let Some(meta) = message_meta(item) {
        payload.insert("meta".into(), meta);
    }
    payload
}

/// `processGiftRedemption`, `youtube.html` 7549-7601.
fn gift_received(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let own = ctx.texts.get(
        "membership-gift-received-message",
        "received a gift membership",
    );
    let message = ctx.alert_text(own, text(item, "/snippet/displayMessage"));
    let payload = membership_event(
        item,
        author,
        ctx,
        &["🎁"],
        true,
        &message,
        "gift_recipient",
        text(details, "/memberLevelName"),
        "giftredemption",
    );
    Value::Object(keep_moderator(payload, author))
}

/// `processNewSponsorship`, `youtube.html` 7663-7715.
fn new_sponsor(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let own = ctx
        .texts
        .get("membership-new-member-message", "just became a member!");
    let message = ctx.alert_text(own, text(item, "/snippet/displayMessage"));
    Value::Object(membership_event(
        item,
        author,
        ctx,
        &[MEMBER],
        true,
        &message,
        "new_sponsor",
        text(details, "/memberLevelName"),
        "sponsorship",
    ))
}

/// `processGiftPurchase`, `youtube.html` 7603-7661.
fn gift_purchase(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let count = details
        .get("giftMembershipsCount")
        .and_then(Value::as_u64)
        .filter(|count| *count > 0)
        .unwrap_or(1);
    let level = text(details, "/giftMembershipsLevelName");
    let word = if count == 1 {
        ctx.texts.get("membership-singular", "membership")
    } else {
        ctx.texts.get("membership-plural", "memberships")
    };
    let verb = ctx.texts.get("membership-gifted-verb", "gifted");
    let suffix = if level.is_empty() {
        String::new()
    } else {
        format!(" ({level})")
    };
    let own = format!("{verb} {count} {word}{suffix}");
    let message = ctx.alert_text(own, text(item, "/snippet/displayMessage"));
    let subtitle = if level.is_empty() {
        format!("{count} {word}")
    } else {
        format!("{count} x {level}")
    };
    let payload = membership_event(
        item,
        author,
        ctx,
        &["💝"],
        false,
        &message,
        "gift_giver",
        &subtitle,
        "giftpurchase",
    );
    Value::Object(keep_moderator(payload, author))
}

/// `processMemberMilestone`, `youtube.html` 7717-7787.
fn milestone(item: &Value, details: &Value, author: &Author, ctx: &Context) -> Value {
    let months = details
        .get("memberMonth")
        .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        .unwrap_or(0);
    let texts = ctx.texts;
    let month_word = if months == 1 {
        texts.get("membership-month-singular", "month")
    } else {
        texts.get("membership-month-plural", "months")
    };
    let celebrates = texts.get("membership-milestone-celebrates", "celebrates");
    let generic = texts.get("membership-milestone-generic", "membership milestone");
    let own = if months > 0 {
        format!(
            "{celebrates} {months} {month_word} {} {}",
            texts.get("membership-of-word", "of"),
            texts.get("membership-generic", "membership")
        )
    } else {
        format!("{celebrates} {generic}")
    };
    let message = ctx.alert_text(own, text(item, "/snippet/displayMessage"));
    let months_text = if months > 0 {
        format!("{months} {month_word}")
    } else {
        generic
    };
    let level = text(details, "/memberLevelName");
    let subtitle = if level.is_empty() {
        months_text
    } else {
        format!("{months_text} - {level}")
    };
    let mut marks = Vec::new();
    if author.owner {
        marks.push(OWNER);
    }
    if author.moderator {
        marks.push(MODERATOR);
    }
    marks.push("🏅");
    Value::Object(membership_event(
        item,
        author,
        ctx,
        &marks,
        true,
        &message,
        "member_milestone",
        &subtitle,
        "membermilestone",
    ))
}

/// A ban or timeout (`processYouTubeUserBanned`, `youtube.html` 4453-4500):
/// the user's lines go, then a `user_banned` event.
fn user_banned(item: &Value, details: &Value, ctx: &Context) -> Vec<Out> {
    let user = &details["bannedUserDetails"];
    let name = text(user, "/displayName")
        .trim_start_matches('@')
        .to_string();
    let user_id = text(user, "/channelId");
    // `normalizeYouTubeBanDurationSeconds`: the digits of the value, above 0.
    let duration = match details.get("banDurationSeconds") {
        Some(Value::String(text)) => text
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(0),
        Some(value) => value.as_f64().map_or(0, |value| value.max(0.0) as u64),
        None => 0,
    };
    // `normalizeYouTubeBanType`: 1 or a text with "perm" is permanent; 2 or
    // a text with "temp" is temporary.
    let ban_type = match details.get("banType") {
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.trim().to_ascii_lowercase(),
        _ => String::new(),
    };
    let temporary = ban_type == "2" || ban_type.contains("temp");
    let permanent_type = ban_type == "1" || (!temporary && ban_type.contains("perm"));
    let published = text(item, "/snippet/publishedAt");
    let ends_at = (duration > 0)
        .then(|| crate::stream::add_seconds(published, duration))
        .flatten()
        .unwrap_or_default();
    let meta = json!({
        "platform": ctx.kind(),
        "action": if duration > 0 || temporary { "timeout" } else { "ban" },
        "username": name,
        "displayName": name,
        "userId": user_id,
        "avatarUrl": text(user, "/profileImageUrl"),
        "profileUrl": text(user, "/channelUrl"),
        "moderator": text(item, "/authorDetails/displayName").trim_start_matches('@'),
        "moderatorId": text(item, "/authorDetails/channelId"),
        "reason": "",
        "durationSeconds": if duration > 0 { json!(duration) } else { Value::Null },
        "permanent": permanent_type || (duration == 0 && !temporary),
        "bannedAt": published,
        "endsAt": ends_at,
    });
    let mut out = Vec::new();
    if !user_id.is_empty() || !name.is_empty() {
        out.push(Out::Delete(
            json!({ "type": ctx.kind(), "userid": user_id, "chatname": name }),
        ));
    }
    out.push(Out::Message(json!({
        "type": ctx.kind(),
        "event": "user_banned",
        "meta": meta,
    })));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    static NO_STICKERS: std::sync::LazyLock<Stickers> = std::sync::LazyLock::new(Stickers::new);

    fn ctx_with<'a>(settings: &'a ChatSettings, texts: &'a PayloadTexts) -> Context<'a> {
        Context {
            settings,
            texts,
            shorts: false,
            video_id: "video_one_1",
            stickers: &NO_STICKERS,
        }
    }

    fn author(extra: Value) -> Value {
        let mut author = json!({
            "channelId": "UCviewer",
            "displayName": "@viewer_one",
            "profileImageUrl": "https://example.invalid/a.png",
            "isChatOwner": false,
            "isChatModerator": false,
            "isChatSponsor": false,
        });
        if let (Some(base), Value::Object(extra)) = (author.as_object_mut(), extra) {
            base.extend(extra);
        }
        author
    }

    fn messages(out: Vec<Out>) -> Vec<Value> {
        out.into_iter()
            .filter_map(|out| match out {
                Out::Message(value) => Some(value),
                Out::Delete(_) => None,
            })
            .collect()
    }

    #[test]
    fn a_chat_line_carries_the_page_fields() {
        let (settings, texts) = (ChatSettings::default(), PayloadTexts::default());
        let item = json!({
            "id": "m1",
            "snippet": { "type": "textMessageEvent", "publishedAt": "2026-01-01T00:00:00Z",
                "displayMessage": "hi <b>", "textMessageDetails": { "messageText": "hi <b>" } },
            "authorDetails": author(json!({ "isChatModerator": true, "isChatSponsor": true })),
        });
        let out = messages(map(&item, &ctx_with(&settings, &texts)));
        assert_eq!(
            out,
            vec![json!({
                "chatname": "viewer_one",
                "chatbadges": [{ "type": "text", "text": "🛡️" }, { "type": "text", "text": "⭐" }],
                "userid": "UCviewer",
                "nameColor": "#5e84f1",
                "backgroundColor": "",
                "textColor": "",
                "chatmessage": "hi &lt;b&gt;",
                "chatimg": "https://example.invalid/a.png",
                "hasDonation": "",
                "videoid": "video_one_1",
                "membership": "member",
                "mod": true,
                "type": "youtube",
                "textonly": false,
                "meta": { "messageId": "m1" },
            })]
        );
    }

    #[test]
    fn text_only_member_only_and_limited_member_settings_apply() {
        let texts = PayloadTexts::default();
        let item = |sponsor: bool| {
            json!({
                "id": "m1",
                "snippet": { "type": "TEXT_MESSAGE_EVENT", "displayMessage": "a<b",
                    "textMessageDetails": { "messageText": "a<b" } },
                "authorDetails": author(json!({ "isChatSponsor": sponsor })),
            })
        };
        let text_only = ChatSettings {
            text_only: true,
            ..Default::default()
        };
        let out = messages(map(&item(false), &ctx_with(&text_only, &texts)));
        assert_eq!(out[0]["chatmessage"], json!("a<b"));
        assert_eq!(out[0]["textonly"], json!(true));
        let members = ChatSettings {
            member_chat_only: true,
            ..Default::default()
        };
        assert!(map(&item(false), &ctx_with(&members, &texts)).is_empty());
        assert_eq!(map(&item(true), &ctx_with(&members, &texts)).len(), 1);
        let limited = ChatSettings {
            limited_member_chat: true,
            ..Default::default()
        };
        let out = messages(map(&item(true), &ctx_with(&limited, &texts)));
        assert_eq!(out[0]["membership"], json!(""));
    }

    #[test]
    fn a_super_chat_is_one_event_with_its_amount() {
        let (settings, texts) = (ChatSettings::default(), PayloadTexts::default());
        let item = json!({
            "id": "s1",
            "snippet": { "type": "superChatEvent", "displayMessage": "$5.00 from viewer_one: \"thanks\"",
                "superChatDetails": { "amountDisplayString": "$5.00", "userComment": "thanks", "tier": 2 } },
            "authorDetails": author(json!({ "isChatModerator": true })),
        });
        let out = messages(map(&item, &ctx_with(&settings, &texts)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["event"], json!("superchat"));
        assert_eq!(out[0]["hasDonation"], json!("$5.00"));
        assert_eq!(out[0]["chatmessage"], json!("thanks"));
        assert_eq!(out[0]["textColor"], json!("#111"));
        assert_eq!(out[0]["mod"], json!(true));
        assert_eq!(
            out[0]["chatbadges"],
            json!([{ "type": "text", "text": "🛡️" }])
        );
    }

    #[test]
    fn a_super_sticker_has_its_image_from_the_list_else_its_text() {
        let (settings, texts) = (ChatSettings::default(), PayloadTexts::default());
        let item = json!({
            "id": "k1",
            "snippet": { "type": "superStickerEvent", "displayMessage": "$2.00 from viewer_one",
                "superStickerDetails": { "amountDisplayString": "$2.00",
                    "superStickerMetadata": { "stickerId": "biggest_fans_brb", "altText": "brb" } } },
            "authorDetails": author(json!({})),
        });
        let out = messages(map(&item, &ctx_with(&settings, &texts)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["event"], json!("supersticker"));
        assert_eq!(out[0]["chatmessage"], json!("$2.00 from viewer_one"));
        assert_eq!(out[0]["contentimg"], json!(""));
        let stickers = crate::stickers::parse("biggest_fans_brb,https://example.invalid/brb");
        let ctx = Context {
            stickers: &stickers,
            ..ctx_with(&settings, &texts)
        };
        let out = messages(map(&item, &ctx));
        assert_eq!(out[0]["chatmessage"], json!(""));
        assert_eq!(out[0]["contentimg"], json!("https://example.invalid/brb"));
    }

    #[test]
    fn membership_events_use_youtube_text_until_the_app_sets_texts() {
        let settings = ChatSettings::default();
        let texts = PayloadTexts::default();
        let gifting = json!({
            "id": "g1",
            "snippet": { "type": "membershipGiftingEvent", "displayMessage": "gifted 5",
                "membershipGiftingDetails": { "giftMembershipsCount": 5, "giftMembershipsLevelName": "Gold" } },
            "authorDetails": author(json!({})),
        });
        let out = messages(map(&gifting, &ctx_with(&settings, &texts)));
        assert_eq!(out[0]["event"], json!("giftpurchase"));
        assert_eq!(out[0]["chatmessage"], json!("gifted 5"));
        assert_eq!(out[0]["subtitle"], json!("5 x Gold"));
        assert_eq!(out[0]["membership"], json!("gift_giver"));
        texts.set(std::collections::HashMap::from([(
            "membership-gifted-verb".into(),
            "schenkte".into(),
        )]));
        let out = messages(map(&gifting, &ctx_with(&settings, &texts)));
        assert_eq!(
            out[0]["chatmessage"],
            json!("schenkte 5 memberships (Gold)")
        );

        let texts = PayloadTexts::default();
        let milestone = json!({
            "id": "t1",
            "snippet": { "type": "memberMilestoneChatEvent", "displayMessage": "",
                "memberMilestoneChatDetails": { "memberMonth": 3, "memberLevelName": "Gold" } },
            "authorDetails": author(json!({ "isChatOwner": true })),
        });
        let out = messages(map(&milestone, &ctx_with(&settings, &texts)));
        assert_eq!(out[0]["event"], json!("membermilestone"));
        assert_eq!(
            out[0]["chatmessage"],
            json!("celebrates 3 months of membership")
        );
        assert_eq!(out[0]["subtitle"], json!("3 months - Gold"));
        assert_eq!(
            out[0]["chatbadges"],
            json!([{ "type": "text", "text": "👑" }, { "type": "text", "text": "🏅" }])
        );

        let sponsor = json!({
            "id": "n1",
            "snippet": { "type": "newSponsorEvent", "displayMessage": "Welcome!",
                "newSponsorDetails": { "memberLevelName": "Gold" } },
            "authorDetails": author(json!({})),
        });
        let out = messages(map(&sponsor, &ctx_with(&settings, &texts)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["event"], json!("sponsorship"));
        assert_eq!(out[0]["membership"], json!("new_sponsor"));
        assert_eq!(out[0]["nameColor"], json!("#107516"));
    }

    #[test]
    fn deletions_and_bans_remove_lines() {
        let (settings, texts) = (ChatSettings::default(), PayloadTexts::default());
        let ctx = ctx_with(&settings, &texts);
        let deleted = json!({
            "id": "d1",
            "snippet": { "type": "messageDeletedEvent", "messageDeletedDetails": { "deletedMessageId": "m1" } },
            "authorDetails": author(json!({ "isChatModerator": true })),
        });
        assert_eq!(
            map(&deleted, &ctx),
            vec![Out::Delete(
                json!({ "type": "youtube", "meta": { "messageId": "m1" } })
            )]
        );
        let banned = json!({
            "id": "b1",
            "snippet": { "type": "userBannedEvent", "publishedAt": "2026-01-01T00:00:00Z",
                "userBannedDetails": { "banType": "temporary", "banDurationSeconds": 300,
                    "bannedUserDetails": { "channelId": "UCbad", "displayName": "bad_one" } } },
            "authorDetails": author(json!({ "isChatModerator": true })),
        });
        let out = map(&banned, &ctx);
        assert_eq!(
            out[0],
            Out::Delete(json!({ "type": "youtube", "userid": "UCbad", "chatname": "bad_one" }))
        );
        let Out::Message(event) = &out[1] else {
            panic!("an event follows")
        };
        assert_eq!(event["event"], json!("user_banned"));
        assert_eq!(event["meta"]["action"], json!("timeout"));
        assert_eq!(event["meta"]["endsAt"], json!("2026-01-01T00:05:00.000Z"));
        assert_eq!(event["meta"]["permanent"], json!(false));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn a_shorts_source_sends_its_own_type() {
        let (settings, texts) = (ChatSettings::default(), PayloadTexts::default());
        let ctx = Context {
            shorts: true,
            ..ctx_with(&settings, &texts)
        };
        let item = json!({
            "id": "m1",
            "snippet": { "type": "textMessageEvent", "displayMessage": "hi" },
            "authorDetails": author(json!({})),
        });
        assert_eq!(
            messages(map(&item, &ctx))[0]["type"],
            json!("youtubeshorts")
        );
    }
}
