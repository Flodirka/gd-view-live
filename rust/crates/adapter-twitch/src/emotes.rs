//! Chat text to `chatmessage`, as 0.2.7 renders it: native emotes
//! (`renderTwitchNativeEmotes`, `app/shared/utils/twitchEmotes.js` 220-299),
//! cheermotes and HTML escaping (`replaceEmotesWithImages`,
//! `app/sources/websocket/twitch.js` 3295-3376; `escapeHtml` 3478).
//! Emote positions count UTF-16 units, as JavaScript string indices do.

use crate::irc::parse_int;

/// `escapeHtml` of twitch.js.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(c),
        }
    }
    out
}

/// `defaultEscape` of twitchEmotes.js, used for attributes.
fn escape_attribute(text: &str) -> String {
    escape_html(text).replace("&#039;", "&#39;")
}

/// JavaScript object key order: integer keys ascending, then the others in
/// arrival order.
fn js_key_order(ids: &mut [(String, Vec<String>)]) {
    let index = |id: &str| {
        let canonical = id.parse::<u32>().ok().filter(|n| n.to_string() == id);
        canonical.filter(|n| *n < u32::MAX)
    };
    ids.sort_by(|(a, _), (b, _)| match (index(a), index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
}

/// The emote ranges of a raw `emotes` tag, sorted as `flattenPositions` sorts
/// them: `(id, start, end)` in UTF-16 units.
fn ranges(raw: &str) -> Vec<(String, i64, i64)> {
    // tmi.js `parseComplexTag(tags, "emotes", "/", ":", ",")`.
    let mut ids: Vec<(String, Vec<String>)> = Vec::new();
    for section in raw.split('/') {
        let mut fields = section.split(':');
        let id = fields.next().unwrap_or("").to_string();
        let positions: Vec<String> = fields
            .next()
            .filter(|value| !value.is_empty())
            .map(|value| value.split(',').map(str::to_string).collect())
            .unwrap_or_default();
        match ids.iter_mut().find(|(name, _)| *name == id) {
            Some(entry) => entry.1 = positions,
            None => ids.push((id, positions)),
        }
    }
    js_key_order(&mut ids);
    let mut flat = Vec::new();
    for (id, positions) in ids {
        let id = id.trim().to_string();
        if id.is_empty() {
            continue;
        }
        for range in positions {
            let mut bounds = range.split('-');
            let start = bounds.next().and_then(parse_int);
            let end = bounds.next().and_then(parse_int);
            if let (Some(start), Some(end)) = (start, end) {
                let start = start.max(0);
                flat.push((id.clone(), start, end.max(start)));
            }
        }
    }
    flat.sort_by_key(|(_, start, end)| (*start, *end));
    flat
}

/// `renderTwitchNativeEmotes(text, emotes, { textOnly, textIsSafe: textOnly,
/// imageClassName: 'regular-emote' })`.
fn render_native(text: &str, raw: &str, text_only: bool) -> String {
    let escape = |segment: &str| {
        if text_only {
            segment.to_string()
        } else {
            escape_html(segment)
        }
    };
    let flat = ranges(raw);
    if flat.is_empty() {
        return escape(text);
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let slice = |from: usize, to: usize| String::from_utf16_lossy(&units[from..to]);
    let length = units.len() as i64;
    let mut cursor: i64 = 0;
    let mut out = String::new();
    for (id, start, end) in flat {
        if end < cursor || start < 0 || start > length - 1 {
            continue;
        }
        let bounded = end.min(length - 1);
        if bounded < start {
            continue;
        }
        if start > cursor {
            out.push_str(&escape(&slice(cursor as usize, start as usize)));
        }
        let token = slice(start as usize, bounded as usize + 1);
        if text_only {
            out.push_str(&token);
        } else {
            let url = format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0");
            let alt = escape_attribute(&token);
            out.push_str(&format!(
                "<img src=\"{}\" alt=\"{alt}\" title=\"{alt}\" class=\"regular-emote\">",
                escape_attribute(&url)
            ));
        }
        cursor = bounded + 1;
    }
    if cursor < length {
        out.push_str(&escape(&slice(cursor as usize, units.len())));
    }
    out
}

/// The cheermote names of the 0.2.7 pattern, in its order.
const CHEERMOTES: &[&str] = &[
    "Cheer",
    "Kappa",
    "Kreygasm",
    "SwiftRage",
    "4Head",
    "PJSalt",
    "MrDestructoid",
    "TriHard",
    "NotLikeThis",
    "FailFish",
    "VoHiYo",
    "PogChamp",
    "FrankerZ",
    "HeyGuys",
    "DansGame",
    "EleGiggle",
    "BibleThump",
    "Jebaited",
    "SeemsGood",
    "LUL",
    "VoteYea",
    "VoteNay",
    "HotPokket",
    "OpieOP",
    "FutureMan",
    "FBCatch",
    "TBAngel",
    "PeteZaroll",
    "TwitchUnity",
    "CoolStoryBob",
    "PopCorn",
    "KAPOW",
    "PowerUpR",
    "PowerUpL",
    "DarkMode",
    "HSCheers",
    "PurpleStar",
    "FBPass",
    "FBRun",
    "FBChallenge",
    "RedCoat",
    "GreenTeam",
    "PurpleTeam",
    "HolidayCheer",
    "BitBoss",
    "Streamlabs",
];

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `\b(name)(\d+)\b` at `at`: the name as written and the end of the digits.
fn cheermote_at(chars: &[char], at: usize) -> Option<(String, usize, usize)> {
    if at > 0 && word(chars[at - 1]) {
        return None;
    }
    for name in CHEERMOTES {
        let length = name.chars().count();
        let Some(candidate) = chars.get(at..at + length) else {
            continue;
        };
        if !candidate
            .iter()
            .zip(name.chars())
            .all(|(a, b)| a.eq_ignore_ascii_case(&b))
        {
            continue;
        }
        let digits_from = at + length;
        let mut end = digits_from;
        while end < chars.len() && chars[end].is_ascii_digit() {
            end += 1;
        }
        if end == digits_from || chars.get(end).is_some_and(|c| word(*c)) {
            continue;
        }
        return Some((candidate.iter().collect(), digits_from, end));
    }
    None
}

fn replace_cheermotes(text: &str, text_only: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let Some((name, digits_from, end)) = cheermote_at(&chars, at) else {
            out.push(chars[at]);
            at += 1;
            continue;
        };
        let digits: String = chars[digits_from..end].iter().collect();
        let amount = parse_int(&digits).unwrap_or(0);
        if text_only {
            out.push_str(&format!("{name} {amount}"));
        } else {
            let tier = match amount {
                a if a >= 10_000 => 10_000,
                a if a >= 5_000 => 5_000,
                a if a >= 1_000 => 1_000,
                a if a >= 100 => 100,
                _ => 1,
            };
            let color = match tier {
                10_000 => "#f43021",
                5_000 => "#1db2a5",
                1_000 => "#0eba26",
                100 => "#9c3ee8",
                _ => "#979797",
            };
            let label = escape_html(&format!("{name} {amount}"));
            out.push_str(&format!(
                "<img src=\"https://d3aqoihi2n8ty8.cloudfront.net/actions/{}/dark/animated/{tier}/1.gif\" alt=\"{label}\" title=\"{label}\" class=\"regular-emote\"/><strong style=\"color: {color}; margin-left: 2px;\">{amount}</strong>",
                name.to_lowercase()
            ));
        }
        at = end;
    }
    out
}

/// Apply `transform` to the text outside `<…>` tags (HTML mode) or to the
/// whole text (text-only mode).
fn map_text(text: &str, text_only: bool, transform: impl Fn(&str) -> String) -> String {
    if text_only {
        return transform(text);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open + 1..].find('>').filter(|close| *close > 0) else {
            break;
        };
        let close = open + 1 + close;
        out.push_str(&transform(&rest[..open]));
        out.push_str(&rest[open..=close]);
        rest = &rest[close + 1..];
    }
    out.push_str(&transform(rest));
    out
}

/// `replaceEmotesWithImages(text, emotes, isBitMessage)` with no third-party
/// emote list.
pub fn render(text: &str, emotes: Option<&str>, bits: bool, text_only: bool) -> String {
    let mut working = match emotes {
        Some(raw) if !text.is_empty() => render_native(text, raw, text_only),
        _ if text_only => text.to_string(),
        _ => escape_html(text),
    };
    if bits {
        working = map_text(&working, text_only, |part| {
            replace_cheermotes(part, text_only)
        });
    }
    working
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_emotes_become_images_and_text_is_escaped() {
        assert_eq!(
            render("Kappa <hi> Kappa", Some("25:0-4,11-15"), false, false),
            "<img src=\"https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0\" alt=\"Kappa\" title=\"Kappa\" class=\"regular-emote\"> &lt;hi&gt; <img src=\"https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0\" alt=\"Kappa\" title=\"Kappa\" class=\"regular-emote\">"
        );
        assert_eq!(
            render("Kappa <hi>", Some("25:0-4"), false, true),
            "Kappa <hi>"
        );
        assert_eq!(render("a 'b'", None, false, false), "a &#039;b&#039;");
    }

    #[test]
    fn positions_count_utf16_units() {
        // 😀 is two UTF-16 units, so the emote starts at 3.
        assert_eq!(
            render("😀 Kappa", Some("25:3-7"), false, false),
            "😀 <img src=\"https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0\" alt=\"Kappa\" title=\"Kappa\" class=\"regular-emote\">"
        );
    }

    #[test]
    fn cheermotes_need_word_bounds() {
        assert_eq!(
            render("Cheer100x cheer5", None, true, true),
            "Cheer100x cheer 5"
        );
        assert!(render("PogChamp1000", None, true, false).contains("animated/1000/1.gif"));
    }
}
