//! The relay boundary sanitizer: the GD View Live HTML policy from
//! `app/libs/objects.js` (`getSSNXSSFilter`, `sanitizeRelayPayloadFields`).
//!
//! The hub sanitizes at ingress, exactly as `sendToDestinations` does
//! (`app/background.js:8423`, `:8442`, `:8578`), so the dock, the relay and
//! every overlay page see the same checked payload.
//!
//! The policy is default-deny: a tag or an attribute that is not declared
//! here is removed, as in the vendored library.
//!
//! Not ported: the CSS declaration filter (no `style` attribute is in the
//! white list), a comment kept as text, and the full named-entity table a
//! browser uses for `textContent`. The Rust core has no page URL, so a
//! relative `src` or `href` that is not root-relative or `./`/`../` is
//! dropped; the Electron hub's page URL is not http(s), so it drops the same
//! values.

use crate::htmltag::{get_attrs, get_tag_name, parse_attr, remove_ranges, slice_chars};
use crate::js::JS_SPACE;
use url::Url;

/// SVG attributes every SVG tag in the white list may carry.
const SVG_GLOBAL_ATTRS: &[&str] = &[
    "class",
    "id",
    "role",
    "aria-label",
    "focusable",
    "transform",
    "fill",
    "stroke",
    "opacity",
];

/// SVG shape attributes (`app/libs/objects.js:260`).
const SVG_SHAPE_ATTRS: &[&str] = &[
    "class",
    "id",
    "role",
    "aria-label",
    "focusable",
    "transform",
    "fill",
    "stroke",
    "opacity",
    "d",
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "width",
    "height",
    "points",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "fill-opacity",
    "fill-rule",
    "clip-rule",
];

/// The white list of `getSSNXSSFilter` (`app/libs/objects.js:262-291`).
fn white_attrs(tag: &str) -> Option<&'static [&'static str]> {
    Some(match tag {
        "a" => &["href", "target", "title"],
        "img" => &[
            "src", "srcset", "alt", "title", "class", "loading", "decoding",
        ],
        "span" | "b" | "strong" | "i" | "em" | "u" | "s" | "small" | "code" => &["class"],
        "br" | "title" | "desc" | "defs" => &[],
        "svg" => &[
            "class",
            "id",
            "viewbox",
            "width",
            "height",
            "role",
            "aria-label",
            "focusable",
            "xmlns",
            "fill",
            "stroke",
            "preserveaspectratio",
        ],
        "g" => SVG_GLOBAL_ATTRS,
        "path" | "circle" | "rect" | "ellipse" | "line" | "polyline" | "polygon" => SVG_SHAPE_ATTRS,
        "lineargradient" => &[
            "id",
            "x1",
            "y1",
            "x2",
            "y2",
            "gradientunits",
            "gradienttransform",
        ],
        "radialgradient" => &[
            "id",
            "cx",
            "cy",
            "r",
            "fx",
            "fy",
            "fr",
            "gradientunits",
            "gradienttransform",
        ],
        "stop" => &["offset", "stop-color", "stop-opacity"],
        "text" => &[
            "class",
            "id",
            "role",
            "aria-label",
            "focusable",
            "transform",
            "fill",
            "stroke",
            "opacity",
            "x",
            "y",
            "dx",
            "dy",
            "font-size",
            "font-family",
            "text-anchor",
            "dominant-baseline",
        ],
        _ => return None,
    })
}

/// The tags the vendored filter treats as SVG (`objects.js:296`).
#[allow(dead_code)]
fn is_svg_tag(tag: &str) -> bool {
    matches!(
        tag,
        "svg"
            | "g"
            | "path"
            | "circle"
            | "rect"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "defs"
            | "lineargradient"
            | "radialgradient"
            | "stop"
            | "title"
            | "desc"
            | "text"
    )
}

/// Tags whose body is stripped (`script`, `style`).
const STRIP_BODY_TAGS: &[&str] = &["script", "style"];

/// `escapeHtml` of the vendored library: only `<` and `>`. It runs on the
/// text between tags, so a payload cannot reopen a tag through it.
fn escape_html(text: &str) -> String {
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// `friendlyAttrValue`: unescape a quoted entity, decode numeric entities and
/// the two HTML5 danger entities, turn control characters into spaces, trim.
fn friendly_attr_value(text: &str) -> String {
    let unescaped = unescape_quote(text);
    let decoded = decode_html_entities(&unescaped);
    let danger_free = decode_html5_danger_entities(&decoded);
    clear_non_printable(&danger_free)
}

fn unescape_quote(text: &str) -> String {
    text.replace("&quot;", "\"")
}

/// `escapeHtmlEntities`: `&#NN;` and `&#xHH;` become the code point that JS
/// `String.fromCharCode` produces, which is the value modulo 2^16.
fn decode_html_entities(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("&#") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let (digits, hex) = match after.strip_prefix('x').or_else(|| after.strip_prefix('X')) {
            Some(tail) => (alnum_prefix(tail), true),
            None => (alnum_prefix(after), false),
        };
        if digits.is_empty() {
            out.push_str("&#");
            rest = &rest[start + 2..];
            continue;
        }
        let value = if hex {
            u32::from_str_radix(digits, 16).ok()
        } else {
            digits.parse::<u32>().ok()
        };
        let code = match value {
            Some(code) if code <= 0xFFFF => Some(code),
            Some(code) => Some(code & 0xFFFF),
            None => None,
        };
        match code.and_then(char::from_u32) {
            Some(ch) => out.push(ch),
            None => out.push('\u{FFFD}'),
        };
        rest = &rest[start + 2 + digits.len() + usize::from(hex)..];
    }
    out.push_str(rest);
    out
}

fn alnum_prefix(text: &str) -> &str {
    let end = text
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_alphanumeric())
        .map(|(index, _)| index)
        .unwrap_or(text.len());
    &text[..end]
}

/// `hasUnsafeUrlCharacters` (`objects.js:102`): controls, DEL, the four quote
/// and angle characters, a backtick, and JS white space.
pub fn has_unsafe_url_characters(value: &str) -> bool {
    value.chars().any(|ch| {
        matches!(
            ch,
            '\u{0000}'..='\u{001F}' | '\u{007F}' | '<' | '>' | '"' | '\'' | '`'
        ) || JS_SPACE.contains(&ch)
    })
}

/// `sanitizeXSSUrl` (`objects.js:106`).
///
/// The Rust core has no page URL, so a value that is not absolute, not
/// root-relative and not `./`/`../` is dropped. The Electron hub's page URL
/// is not http(s) and drops the same values.
pub fn sanitize_url(value: &str, allow_data_image: bool) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    if allow_data_image && is_data_image(raw) {
        return raw.chars().filter(|ch| !ch.is_whitespace()).collect();
    }
    if raw.starts_with('/') || raw.starts_with("./") || raw.starts_with("../") {
        return if has_unsafe_url_characters(raw) {
            String::new()
        } else {
            raw.to_string()
        };
    }
    if has_unsafe_url_characters(raw) {
        return String::new();
    }
    match Url::parse(raw) {
        Ok(parsed) if parsed.scheme() == "http" || parsed.scheme() == "https" => parsed.to_string(),
        _ => String::new(),
    }
}

/// `data:image/(png|jpe?g|gif|webp|avif);base64,<base64>`.
fn is_data_image(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("data:image/") else {
        return false;
    };
    let (kind, tail) = match rest.split_once(';') {
        Some((kind, tail)) => (kind, tail),
        None => return false,
    };
    let image = matches!(kind, "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif");
    let base64 = match tail.strip_prefix("base64,") {
        Some(payload) => {
            !payload.is_empty()
                && payload
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '=' | ' '))
        }
        None => false,
    };
    image && base64
}

/// `sanitizeXSSSrcset` (`objects.js:125`).
#[allow(dead_code)]
fn sanitize_srcset(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() || raw.chars().count() > 4000 {
        return String::new();
    }
    let mut safe = Vec::new();
    for candidate in raw.split(',').take(8) {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            continue;
        }
        let parts: Vec<&str> = candidate.split_whitespace().collect();
        if parts.is_empty() || parts.len() > 2 {
            continue;
        }
        let url = sanitize_url(parts[0], false);
        if url.is_empty() {
            continue;
        }
        let descriptor = parts.get(1).copied().unwrap_or("");
        let ok = descriptor.is_empty() || is_srcset_descriptor(descriptor);
        if !ok {
            continue;
        }
        safe.push(if descriptor.is_empty() {
            url
        } else {
            format!("{url} {descriptor}")
        });
    }
    safe.join(", ")
}

#[allow(dead_code)]
fn is_srcset_descriptor(descriptor: &str) -> bool {
    if let Some(width) = descriptor.strip_suffix('w') {
        return !width.is_empty() && width.chars().all(|ch| ch.is_ascii_digit());
    }
    if let Some(density) = descriptor.strip_suffix('x') {
        if density.is_empty() {
            return false;
        }
        let (whole, fraction) = match density.split_once('.') {
            Some((whole, fraction)) => (whole, fraction),
            None => (density, ""),
        };
        return whole.chars().all(|ch| ch.is_ascii_digit())
            && fraction.chars().all(|ch| ch.is_ascii_digit())
            && !(whole.is_empty() && fraction.is_empty());
    }
    false
}

/// `sanitizeXSSClass` (`objects.js:144`).
#[allow(dead_code)]
fn sanitize_class(value: &str) -> String {
    value
        .split(|ch: char| ch.is_whitespace())
        .filter(|token| {
            !token.is_empty()
                && token
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `sanitizeXSSId` (`objects.js:153`).
#[allow(dead_code)]
fn sanitize_id(value: &str) -> String {
    let raw = value.trim();
    let mut chars = raw.chars();
    let first = chars.next();
    let ok = matches!(first, Some(ch) if ch.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    if ok {
        raw.to_string()
    } else {
        String::new()
    }
}

/// `sanitizeXSSNumber` (`objects.js:158`).
#[allow(dead_code)]
fn sanitize_number(value: &str) -> String {
    let raw = value.trim();
    // `rem` before `em`: the unit match is an alternation, not a chain.
    let body = if let Some(rest) = raw.strip_suffix("rem") {
        rest
    } else if let Some(rest) = raw.strip_suffix("px") {
        rest
    } else if let Some(rest) = raw.strip_suffix("em") {
        rest
    } else if let Some(rest) = raw.strip_suffix('%') {
        rest
    } else {
        raw
    };
    if body.is_empty() {
        return String::new();
    }
    let unsigned = body.strip_prefix('-').unwrap_or(body);
    let (mantissa, exponent) = match unsigned
        .split_once('e')
        .or_else(|| unsigned.split_once('E'))
    {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    if mantissa.is_empty() {
        return String::new();
    }
    let mantissa_ok = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            let whole_ok = whole.is_empty() || whole.chars().all(|ch| ch.is_ascii_digit());
            let fraction_ok = fraction.chars().all(|ch| ch.is_ascii_digit());
            whole_ok && fraction_ok && !(whole.is_empty() && fraction.is_empty())
        }
        None => mantissa.chars().all(|ch| ch.is_ascii_digit()),
    };
    if !mantissa_ok {
        return String::new();
    }
    if let Some(exponent) = exponent {
        let signed = exponent
            .strip_prefix('-')
            .or_else(|| exponent.strip_prefix('+'))
            .unwrap_or(exponent);
        if signed.is_empty() || !signed.chars().all(|ch| ch.is_ascii_digit()) {
            return String::new();
        }
    }
    raw.to_string()
}

/// `sanitizeXSSNumberList` (`objects.js:163`).
#[allow(dead_code)]
fn sanitize_number_list(value: &str, min: usize, max: usize) -> String {
    let raw = value.trim();
    let allowed = |ch: char| {
        ch.is_ascii_digit()
            || matches!(ch, 'e' | 'E' | '+' | '-' | '.' | ',' | '%')
            || JS_SPACE.contains(&ch)
    };
    if raw.is_empty() || !raw.chars().all(allowed) {
        return String::new();
    }
    let parts: Vec<&str> = raw
        .split(|ch: char| ch == ',' || JS_SPACE.contains(&ch))
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < min || parts.len() > max {
        return String::new();
    }
    if parts.iter().any(|part| sanitize_number(part).is_empty()) {
        return String::new();
    }
    raw.to_string()
}

/// `sanitizeXSSColor` (`objects.js:174`).
#[allow(dead_code)]
fn sanitize_color(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    if matches!(
        raw.to_ascii_lowercase().as_str(),
        "none" | "currentcolor" | "transparent"
    ) {
        return raw.to_string();
    }
    if let Some(hex) = raw.strip_prefix('#') {
        if (3..=8).contains(&hex.chars().count()) && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return raw.to_string();
        }
        return String::new();
    }
    if let Some(args) = function_args(raw, "rgb") {
        return if is_rgb_args(&args) {
            raw.to_string()
        } else {
            String::new()
        };
    }
    if let Some(args) = function_args(raw, "hsl") {
        return if is_hsl_args(&args) {
            raw.to_string()
        } else {
            String::new()
        };
    }
    if raw.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return raw.to_string();
    }
    if let Some(name) = raw.strip_prefix("url(") {
        if let Some(name) = name.strip_suffix(')') {
            let name = name.trim();
            if let Some(hash) = name.strip_prefix('#') {
                let mut chars = hash.chars();
                let first = chars.next();
                let ok = matches!(first, Some(ch) if ch.is_ascii_alphabetic())
                    && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
                if ok {
                    return raw.to_string();
                }
            }
        }
    }
    String::new()
}

/// The inside of `name( ... )`, when `raw` is that call in lower case.
#[allow(dead_code)]
fn function_args(raw: &str, name: &str) -> Option<Vec<String>> {
    let lower = raw.to_ascii_lowercase();
    let body = lower.strip_prefix(name)?.strip_suffix(')')?;
    if body.contains('(') || body.contains(')') {
        return None;
    }
    Some(body.split(',').map(str::trim).map(str::to_string).collect())
}

/// `sanitizeXSSPath` (`objects.js:185`).
#[allow(dead_code)]
fn sanitize_path(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() || raw.chars().count() > 12000 {
        return String::new();
    }
    let ok = raw.chars().all(|ch| {
        ch.is_ascii_alphanumeric() || matches!(ch, 'e' | 'E' | '+' | '-' | '.' | ',' | ' ')
    });
    if ok {
        raw.to_string()
    } else {
        String::new()
    }
}

/// `sanitizeXSSPoints` (`objects.js:191`).
#[allow(dead_code)]
fn sanitize_points(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() || raw.chars().count() > 8000 {
        return String::new();
    }
    let allowed = |ch: char| {
        ch.is_ascii_digit()
            || matches!(ch, 'e' | 'E' | '+' | '-' | '.' | ',')
            || JS_SPACE.contains(&ch)
            || ch == '%'
    };
    if raw.chars().all(allowed) {
        raw.to_string()
    } else {
        String::new()
    }
}

/// `sanitizeXSSTransform` (`objects.js:197`).
#[allow(dead_code)]
fn sanitize_transform(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() || raw.chars().count() > 2000 {
        return String::new();
    }
    let allowed = |ch: char| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, 'e' | 'E' | '+' | '-' | '.' | ',' | '(' | ')')
            || JS_SPACE.contains(&ch)
            || ch == '%'
    };
    if !raw.chars().all(allowed) {
        return String::new();
    }
    if is_transform_list(raw) {
        raw.to_string()
    } else {
        String::new()
    }
}

/// `^\s*(?:(?:matrix|translate|scale|rotate|skewX|skewY)\s*\([-+0-9eE.,\s%]+\)\s*)+$`.
#[allow(dead_code)]
fn is_transform_list(raw: &str) -> bool {
    const NAMES: &[&str] = &["matrix", "translate", "scale", "rotate", "skewX", "skewY"];
    let chars: Vec<char> = raw.chars().collect();
    let mut index = 0usize;
    let space = |ch: char| JS_SPACE.contains(&ch);
    while index < chars.len() && space(chars[index]) {
        index += 1;
    }
    let mut count = 0usize;
    while index < chars.len() {
        let rest: String = chars[index..].iter().collect();
        let name = match NAMES.iter().find(|name| {
            rest.to_ascii_lowercase()
                .starts_with(&name.to_ascii_lowercase())
        }) {
            Some(name) => *name,
            None => return false,
        };
        index += name.chars().count();
        while index < chars.len() && space(chars[index]) {
            index += 1;
        }
        if index >= chars.len() || chars[index] != '(' {
            return false;
        }
        index += 1;
        let body_start = index;
        while index < chars.len()
            && matches!(
                chars[index],
                '-' | '+' | '0'..='9' | 'e' | 'E' | '.' | ',' | '%'
            )
            || (index < chars.len() && space(chars[index]))
        {
            index += 1;
        }
        if index == body_start || index >= chars.len() || chars[index] != ')' {
            return false;
        }
        index += 1;
        count += 1;
        while index < chars.len() && space(chars[index]) {
            index += 1;
        }
    }
    count > 0
}

/// `rgba?(\s*\d{1,3}\s*,\s*\d{1,3}\s*,\s*\d{1,3}\s*(\s*,\s*(0|1|0?\.\d+))?)`.
#[allow(dead_code)]
fn is_rgb_args(args: &[String]) -> bool {
    if args.len() != 3 && args.len() != 4 {
        return false;
    }
    if !args[..3].iter().all(|arg| is_byte(arg)) {
        return false;
    }
    match args.get(3) {
        Some(alpha) => is_alpha(alpha),
        None => true,
    }
}

#[allow(dead_code)]
fn is_byte(arg: &str) -> bool {
    !arg.is_empty() && arg.len() <= 3 && arg.chars().all(|ch| ch.is_ascii_digit())
}

/// `0`, `1` or `0.` followed by digits.
#[allow(dead_code)]
fn is_alpha(arg: &str) -> bool {
    if arg == "0" || arg == "1" {
        return true;
    }
    match arg.strip_prefix("0.") {
        Some(fraction) => !fraction.is_empty() && fraction.chars().all(|ch| ch.is_ascii_digit()),
        None => false,
    }
}

/// `hsla?(\s*-?\d+(deg)?\s*,\s*\d{1,3}%\s*,\s*\d{1,3}%\s*(\s*,\s*alpha)?)`.
#[allow(dead_code)]
fn is_hsl_args(args: &[String]) -> bool {
    if args.len() != 3 && args.len() != 4 {
        return false;
    }
    if !is_hue(&args[0]) || !is_percent(&args[1]) || !is_percent(&args[2]) {
        return false;
    }
    match args.get(3) {
        Some(alpha) => is_alpha(alpha),
        None => true,
    }
}

#[allow(dead_code)]
fn is_hue(arg: &str) -> bool {
    let body = arg.strip_suffix("deg").unwrap_or(arg);
    let digits = body.strip_prefix('-').unwrap_or(body);
    !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit())
}

#[allow(dead_code)]
fn is_percent(arg: &str) -> bool {
    match arg.strip_suffix('%') {
        Some(digits) => {
            (1..=3).contains(&digits.chars().count()) && digits.chars().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

/// `clearNonPrintableCharacter`: a code unit below 32 becomes a space.
fn clear_non_printable(text: &str) -> String {
    let mapped: String = text
        .chars()
        .map(|ch| if (ch as u32) < 32 { ' ' } else { ch })
        .collect();
    mapped.trim_matches(JS_SPACE).to_string()
}

/// Decode the two HTML5 danger entities: `&colon;` -> `:` and `&newline;` -> space.
fn decode_html5_danger_entities(text: &str) -> String {
    text.replace("&colon;", ":").replace("&newline;", " ")
}

/// `escapeAttrValue`: `escapeQuote` then `escapeHtml`.
#[allow(dead_code)]
fn escape_attr_value(text: &str) -> String {
    escape_html(&text.replace('"', "&quot;"))
}

/// `parseTag` of the vendored library, ported in `htmltag`.
///
/// The walk is character by character, as in JS: a quote only opens inside a
/// tag and only when the characters before it are white space or `=`.
struct FilterRun<'a> {
    html: &'a str,
    out: String,
    /// Output length in UTF-16 code units, as JS `rethtml.length` counts it.
    units: usize,
    /// Output ranges of a `script` or `style` body, removed at the end.
    remove: Vec<(usize, usize)>,
    body_start: Option<usize>,
}

impl<'a> FilterRun<'a> {
    fn push_text(&mut self, text: &str) {
        self.out.push_str(&escape_html(text));
        self.units += text.encode_utf16().count();
    }

    fn push_html(&mut self, text: &str) {
        self.out.push_str(text);
        self.units += text.encode_utf16().count();
    }

    fn run(&mut self) -> String {
        let chars: Vec<char> = self.html.chars().collect();
        let len = chars.len();
        let mut last_pos = 0usize;
        let mut tag_start: Option<usize> = None;
        let mut quote_start: Option<char> = None;
        let mut current_pos = 0usize;
        while current_pos < len {
            let c = chars[current_pos];
            let Some(start) = tag_start else {
                if c == '<' {
                    tag_start = Some(current_pos);
                }
                current_pos += 1;
                continue;
            };
            match quote_start {
                None => {
                    if c == '<' {
                        self.push_text(&slice_chars(&chars, last_pos, current_pos));
                        tag_start = Some(current_pos);
                        last_pos = current_pos;
                    } else if c == '>' || current_pos + 1 == len {
                        self.push_text(&slice_chars(&chars, last_pos, start));
                        let current_html = slice_chars(&chars, start, current_pos + 1);
                        let name = get_tag_name(&current_html);
                        let closing = current_html.starts_with("</");
                        self.on_tag(&name, &current_html, closing);
                        last_pos = current_pos + 1;
                        tag_start = None;
                    } else if c == '"' || c == '\'' {
                        let mut step = 1usize;
                        while let Some(previous) = current_pos.checked_sub(step) {
                            let ic = chars[previous];
                            if ic == '=' {
                                quote_start = Some(c);
                                break;
                            }
                            if !JS_SPACE.contains(&ic) {
                                break;
                            }
                            step += 1;
                        }
                    }
                }
                Some(open) => {
                    if c == open {
                        quote_start = None;
                    }
                }
            }
            current_pos += 1;
        }
        if last_pos < len {
            self.push_text(&slice_chars(&chars, last_pos, len));
        }
        if self.remove.is_empty() {
            return std::mem::take(&mut self.out);
        }
        remove_ranges(&std::mem::take(&mut self.out), &self.remove)
    }

    /// The `onTag` callback of the white list, plus the ignore rules.
    fn on_tag(&mut self, tag: &str, html: &str, closing: bool) {
        let position = self.units;
        let Some(white) = white_attrs(tag) else {
            if STRIP_BODY_TAGS.contains(&tag) {
                if closing {
                    // Record end position BEFORE pushing the closing marker
                    let end = self.units;
                    self.push_html("[/removed]");
                    self.remove
                        .push((self.body_start.take().unwrap_or(position), end));
                } else {
                    // Push opening marker, then set body_start to position AFTER it
                    self.push_html("[removed]");
                    if self.body_start.is_none() {
                        self.body_start = Some(self.units);
                    }
                }
            }
            // An ignored tag is removed and its content is kept.
            return;
        };
        if closing {
            let rendered = format!("</{tag}>");
            self.push_html(&rendered);
            return;
        }
        let (attrs_html, self_closing) = get_attrs(html);
        let mut rendered = format!("<{tag}");
        let attrs = render_attrs(tag, white, &attrs_html);
        if !attrs.is_empty() {
            rendered.push(' ');
            rendered.push_str(&attrs);
        }
        if self_closing {
            rendered.push_str(" /");
        }
        rendered.push('>');
        self.push_html(&rendered);
    }
}

/// `stripCommentTag` of the vendored library: a comment and everything after
/// an unterminated one is removed.
fn strip_comment_tag(html: &str) -> String {
    let mut out = String::new();
    let mut last_pos = 0usize;
    while last_pos < html.len() {
        let Some(start) = html[last_pos..].find("<!--").map(|at| last_pos + at) else {
            out.push_str(&html[last_pos..]);
            break;
        };
        out.push_str(&html[last_pos..start]);
        let Some(end) = html[start..].find("-->").map(|at| start + at) else {
            break;
        };
        last_pos = end + 3;
    }
    out
}

/// Render the attributes of a white-listed tag: the `onTagAttr` callback of
/// `getSSNXSSFilter` (`app/libs/objects.js:296-322`), then the library default
/// for other white-listed attributes. `onTagAttr` sees every attribute, so its
/// rules apply whether or not the name is in the tag's white list.
fn render_attrs(tag: &str, white: &[&str], attrs_html: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (name, value) in parse_attr(attrs_html) {
        let rendered = if is_svg_tag(tag) {
            svg_attr(&name, &value)
        } else {
            match name.as_str() {
                "href" => url_attr("href", &sanitize_url(&value, false)),
                "src" => url_attr("src", &sanitize_url(&value, true)),
                "srcset" => url_attr("srcset", &sanitize_srcset(&value)),
                "target" => {
                    if value.eq_ignore_ascii_case("_blank") {
                        "target=\"_blank\"".to_string()
                    } else {
                        String::new()
                    }
                }
                "class" => url_attr("class", &sanitize_class(&value)),
                _ if white.contains(&name.as_str()) => {
                    // `safeAttrValue`: an empty value keeps the bare name.
                    let safe = escape_attr_value(&friendly_attr_value(&value));
                    if safe.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}=\"{safe}\"")
                    }
                }
                _ => String::new(),
            }
        };
        if !rendered.is_empty() {
            parts.push(rendered);
        }
    }
    parts.join(" ")
}

/// `name="value"` with the value escaped, or nothing for an empty value.
fn url_attr(name: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("{name}=\"{}\"", escape_attr_value(value))
    }
}

/// `sanitizeXSSSvgAttr` (`app/libs/objects.js:204-250`).
fn svg_attr(name: &str, value: &str) -> String {
    let normalized = name.to_ascii_lowercase();
    let raw = value.trim_matches(JS_SPACE);
    let all = |pred: fn(char) -> bool| !raw.is_empty() && raw.chars().all(pred);
    let keep = |ok: bool| if ok { raw.to_string() } else { String::new() };
    let (output, safe) = match normalized.as_str() {
        "viewbox" => ("viewBox".to_string(), sanitize_number_list(raw, 4, 4)),
        "preserveaspectratio" => (
            "preserveAspectRatio".to_string(),
            keep(all(|c| c.is_ascii_alphanumeric() || JS_SPACE.contains(&c))),
        ),
        "gradientunits" => (
            "gradientUnits".to_string(),
            keep(
                raw.eq_ignore_ascii_case("userSpaceOnUse")
                    || raw.eq_ignore_ascii_case("objectBoundingBox"),
            ),
        ),
        "gradienttransform" => ("gradientTransform".to_string(), sanitize_transform(raw)),
        "class" => (name.to_string(), sanitize_class(raw)),
        "id" => (name.to_string(), sanitize_id(raw)),
        "xmlns" => (name.to_string(), keep(raw == "http://www.w3.org/2000/svg")),
        "role" => (
            name.to_string(),
            keep(all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')),
        ),
        "aria-label" => (
            name.to_string(),
            String::from_utf16_lossy(&raw.encode_utf16().take(200).collect::<Vec<u16>>()),
        ),
        "focusable" => (
            name.to_string(),
            if raw.eq_ignore_ascii_case("true") || raw.eq_ignore_ascii_case("false") {
                raw.to_ascii_lowercase()
            } else {
                String::new()
            },
        ),
        "fill" | "stroke" | "stop-color" => (name.to_string(), sanitize_color(raw)),
        "d" => (name.to_string(), sanitize_path(raw)),
        "points" => (name.to_string(), sanitize_points(raw)),
        "transform" => (name.to_string(), sanitize_transform(raw)),
        "x" | "y" | "x1" | "y1" | "x2" | "y2" | "cx" | "cy" | "r" | "rx" | "ry" | "fx" | "fy"
        | "fr" | "width" | "height" | "stroke-width" | "stroke-miterlimit" | "stroke-opacity"
        | "fill-opacity" | "stop-opacity" | "opacity" | "offset" | "font-size" | "dx" | "dy" => {
            (name.to_string(), sanitize_number(raw))
        }
        "stroke-linecap" | "stroke-linejoin" | "fill-rule" | "clip-rule" | "text-anchor"
        | "dominant-baseline" => (
            name.to_string(),
            keep(all(|c| c.is_ascii_alphabetic() || c == '-')),
        ),
        "font-family" => (
            name.to_string(),
            keep(all(|c| {
                c.is_ascii_alphanumeric()
                    || JS_SPACE.contains(&c)
                    || matches!(c, ',' | '\'' | '"' | '-')
            })),
        ),
        _ => (name.to_string(), String::new()),
    };
    if safe.is_empty() {
        String::new()
    } else {
        format!("{output}=\"{}\"", escape_attr_value(&safe))
    }
}

/// `filterXSS(html)` with the GD View Live white list and attribute rules.
pub fn filter_xss(html: &str) -> String {
    let stripped = strip_comment_tag(html);
    FilterRun {
        html: &stripped,
        out: String::new(),
        units: 0,
        remove: Vec::new(),
        body_start: None,
    }
    .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_xss_allows_basic_tags() {
        let html = "<b>bold</b> <i>italic</i> <a href='http://example.com'>link</a>";
        let result = filter_xss(html);
        assert!(result.contains("<b>bold</b>"));
        assert!(result.contains("<i>italic</i>"));
        assert!(result.contains("<a href=\"http://example.com/\">link</a>"));
    }

    #[test]
    fn filter_xss_strips_script() {
        let html = "<script>alert(1)</script>";
        let result = filter_xss(html);
        eprintln!("filter_xss result: {:?}", result);
        assert!(result.contains("[removed]"));
        assert!(result.contains("[/removed]"));
    }

    #[test]
    fn filter_xss_escapes_text() {
        let html = "<div>5 < 10</div>";
        let result = filter_xss(html);
        assert!(result.contains("5 &lt; 10"));
    }

    #[test]
    fn sanitize_url_allows_https() {
        // Url::parse normalizes by adding trailing slash
        assert_eq!(
            sanitize_url("https://example.com", false),
            "https://example.com/"
        );
    }

    #[test]
    fn filter_xss_drops_relative_src_and_unsafe_href() {
        // The engine resolves a relative address against a non-web page and drops it.
        assert_eq!(filter_xss("hi <img src=\"emote.png\">"), "hi <img>");
        assert_eq!(
            filter_xss("<a href=\"javascript:alert(1)\">x</a>"),
            "<a>x</a>"
        );
        assert_eq!(
            filter_xss("<img src=\"https://cdn.example/e.png\" alt=\"e\">"),
            "<img src=\"https://cdn.example/e.png\" alt=\"e\">"
        );
    }

    #[test]
    fn sanitize_url_blocks_unsafe() {
        assert_eq!(sanitize_url("javascript:alert(1)", false), "");
    }

    #[test]
    fn filter_xss_svg_allowed() {
        let html = "<svg viewBox='0 0 10 10'><circle cx='5' cy='5' r='4'/></svg>";
        let result = filter_xss(html);
        eprintln!("filter_xss SVG result: {:?}", result);
        // `sanitizeXSSSvgAttr` writes the camel-case name back.
        assert!(result.contains("<svg viewBox=\"0 0 10 10\">"));
        assert!(result.contains("<circle cx=\"5\" cy=\"5\" r=\"4\" />"));
    }
}
