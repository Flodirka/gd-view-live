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

use crate::htmltag::{get_attrs, parse_attr, remove_ranges, scan, TagSink};
use crate::js::{js_to_string, truthy, JS_SPACE};
use serde_json::{json, Map, Value};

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
pub(crate) fn decode_html_entities(text: &str) -> String {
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
    web_url_href(raw).unwrap_or_default()
}

/// `new URL(raw).href` for an absolute `http:` or `https:` address, by the
/// WHATWG URL rules. `None` for any other scheme or an invalid address.
///
/// Callers have removed controls, spaces and `<>"'\``. Two differences from
/// a browser: a host with a non-ASCII letter (an IDN host, which a browser
/// writes in punycode) and an IPv6 host give `None`, so the link is dropped.
fn web_url_href(raw: &str) -> Option<String> {
    let colon = raw.find(':')?;
    let scheme = raw[..colon].to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let rest = raw[colon + 1..].trim_start_matches(['/', '\\']);
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);

    let (userinfo, host_port) = match authority.rfind('@') {
        Some(at) => (Some(&authority[..at]), &authority[at + 1..]),
        None => (None, authority),
    };
    let (host, port) = match host_port.rfind(':') {
        Some(at) => (&host_port[..at], Some(&host_port[at + 1..])),
        None => (host_port, None),
    };
    let mut href = format!("{scheme}://");
    if let Some(userinfo) = userinfo {
        let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
        push_encoded(&mut href, user, USERINFO_SET);
        if !password.is_empty() {
            href.push(':');
            push_encoded(&mut href, password, USERINFO_SET);
        }
        if !user.is_empty() || !password.is_empty() {
            href.push('@');
        }
    }
    href.push_str(&web_host(host)?);
    if let Some(port) = port.filter(|port| !port.is_empty()) {
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number: u32 = port.trim_start_matches('0').parse().unwrap_or(0);
        if number > 65535 {
            return None;
        }
        if number != default_port {
            href.push_str(&format!(":{number}"));
        }
    }

    let (before_fragment, fragment) = match tail.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (tail, None),
    };
    let (path, query) = match before_fragment.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (before_fragment, None),
    };
    href.push_str(&web_path(path));
    if let Some(query) = query {
        href.push('?');
        push_encoded(&mut href, query, "");
    }
    if let Some(fragment) = fragment {
        href.push('#');
        push_encoded(&mut href, fragment, "");
    }
    Some(href)
}

/// ASCII characters a browser percent-encodes in the user name and password,
/// beside the characters that callers have already removed.
const USERINFO_SET: &str = "/:;=@[\\]^|{}";

/// ASCII characters a browser percent-encodes in a path segment.
const PATH_SET: &str = "^{}";

/// Append `value`, percent-encoding non-ASCII bytes and the ASCII in `set`.
fn push_encoded(out: &mut String, value: &str, set: &str) {
    for ch in value.chars() {
        if ch.is_ascii() && !set.contains(ch) {
            out.push(ch);
        } else {
            let mut bytes = [0u8; 4];
            for byte in ch.encode_utf8(&mut bytes).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
}

/// The serialized host: percent-decoded, ASCII-lowercased; an IPv4 address
/// in any form the WHATWG parser accepts becomes dotted decimal.
fn web_host(host: &str) -> Option<String> {
    let bytes = percent_decode(host);
    let host = String::from_utf8(bytes).ok()?;
    if host.is_empty() || !host.is_ascii() {
        return None;
    }
    if host
        .chars()
        .any(|ch| ch.is_ascii_control() || " #%/:<>?@[\\]^|".contains(ch))
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let last = host.strip_suffix('.').unwrap_or(&host);
    let last = last.rsplit('.').next().unwrap_or("");
    let numeric = !last.is_empty()
        && (last.bytes().all(|b| b.is_ascii_digit())
            || (last.starts_with("0x") && last[2..].bytes().all(|b| b.is_ascii_hexdigit())));
    if numeric {
        return ipv4(&host);
    }
    Some(host)
}

/// WHATWG IPv4 parser: 1 to 4 parts, each decimal, `0x` hex or `0` octal.
fn ipv4(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 4 {
        return None;
    }
    let mut numbers = Vec::with_capacity(parts.len());
    for part in &parts {
        let (digits, radix) = if let Some(hex) = part.strip_prefix("0x").or(part.strip_prefix("0X"))
        {
            (hex, 16)
        } else if part.len() > 1 && part.starts_with('0') {
            (&part[1..], 8)
        } else {
            (*part, 10)
        };
        let value = if digits.is_empty() {
            if radix == 10 {
                return None;
            }
            0
        } else {
            u64::from_str_radix(digits, radix).ok()?
        };
        numbers.push(value);
    }
    let (last, head) = numbers.split_last()?;
    if head.iter().any(|&n| n > 255) || *last >= 256u64.pow(5 - numbers.len() as u32) {
        return None;
    }
    let mut address = *last;
    for (index, &n) in head.iter().enumerate() {
        address += n << (8 * (3 - index));
    }
    Some(format!(
        "{}.{}.{}.{}",
        address >> 24,
        (address >> 16) & 255,
        (address >> 8) & 255,
        address & 255
    ))
}

/// The serialized path: `\\` is a separator, `.` and `..` segments
/// (also as `%2e`) are resolved, an empty path is `/`.
fn web_path(path: &str) -> String {
    let mut segments: Vec<String> = Vec::new();
    let raw: Vec<&str> = if path.is_empty() {
        Vec::new()
    } else {
        path[1..].split(['/', '\\']).collect()
    };
    let count = raw.len();
    for (index, segment) in raw.into_iter().enumerate() {
        let lower = segment.to_ascii_lowercase();
        let single = matches!(lower.as_str(), "." | "%2e");
        let double = matches!(lower.as_str(), ".." | ".%2e" | "%2e." | "%2e%2e");
        let last = index + 1 == count;
        if double {
            segments.pop();
            if last {
                segments.push(String::new());
            }
        } else if single {
            if last {
                segments.push(String::new());
            }
        } else {
            let mut encoded = String::new();
            push_encoded(&mut encoded, segment, PATH_SET);
            segments.push(encoded);
        }
    }
    format!("/{}", segments.join("/"))
}

fn percent_decode(value: &str) -> Vec<u8> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        if bytes[index] == b'%' {
            if let (Some(high), Some(low)) = (hex(index + 1), hex(index + 2)) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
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

impl TagSink for FilterRun<'_> {
    fn text(&mut self, text: &str) {
        self.push_text(text);
    }
    fn tag(&mut self, name: &str, html: &str, closing: bool) {
        self.on_tag(name, html, closing);
    }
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
        let html = self.html;
        scan(html, self);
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

fn is_js_space(ch: char) -> bool {
    JS_SPACE.contains(&ch)
}

/// Strips `name`, then JS `\s*`, then `:` from the start of `raw`, case
/// ignored.
fn strip_declaration<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    let head = raw.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    raw[name.len()..]
        .trim_start_matches(is_js_space)
        .strip_prefix(':')
}

/// `^\d{min,max}$` on `text`, with the bounds in digits.
fn is_digits(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// `0|1|0?\.\d+`: a CSS alpha in a relay color.
fn is_relay_alpha(text: &str) -> bool {
    if text == "0" || text == "1" {
        return true;
    }
    let fraction = text.strip_prefix('0').unwrap_or(text);
    fraction
        .strip_prefix('.')
        .is_some_and(|digits| is_digits(digits, 1, usize::MAX))
}

/// The arguments of `name(…)` or `namea(…)`, split at commas and trimmed;
/// three without an alpha, four with one. `None` when `raw` has another form.
fn relay_color_args<'a>(raw: &'a str, name: &str) -> Option<Vec<&'a str>> {
    let head = raw.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = &raw[name.len()..];
    let rest = match rest.get(..1) {
        Some(a) if a.eq_ignore_ascii_case("a") => &rest[1..],
        _ => rest,
    };
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    let args: Vec<&str> = inner
        .split(',')
        .map(|arg| arg.trim_matches(is_js_space))
        .collect();
    match args.len() {
        3 => Some(args),
        4 if is_relay_alpha(args[3]) => Some(args),
        _ => None,
    }
}

/// `sanitizeRelayCssColor` (`objects.js:352`): a plain CSS color, or `""`.
pub fn sanitize_relay_css_color(value: &str) -> String {
    let mut raw = value.trim_matches(is_js_space);
    if raw.is_empty() {
        return String::new();
    }
    if let Some(rest) =
        strip_declaration(raw, "color").or_else(|| strip_declaration(raw, "background-color"))
    {
        let rest = rest.trim_end_matches(is_js_space);
        raw = rest
            .strip_suffix(';')
            .unwrap_or(rest)
            .trim_matches(is_js_space);
    }
    let lower = raw.to_ascii_lowercase();
    let calls_function = ["url", "expression"].iter().any(|name| {
        lower.match_indices(name).any(|(at, _)| {
            lower[at + name.len()..]
                .trim_start_matches(is_js_space)
                .starts_with('(')
        })
    });
    if raw.is_empty() || raw.contains(['<', '>', '"', '\'', '{', '}', ';']) || calls_function {
        return String::new();
    }
    let hex = raw.strip_prefix('#').is_some_and(|digits| {
        (3..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit())
    });
    let rgb = relay_color_args(raw, "rgb")
        .is_some_and(|args| args[..3].iter().all(|arg| is_digits(arg, 1, 3)));
    let hsl = relay_color_args(raw, "hsl").is_some_and(|args| {
        let hue = args[0].strip_prefix('-').unwrap_or(args[0]);
        let hue = hue.strip_suffix("deg").unwrap_or(hue);
        let percent = |arg: &str| arg.strip_suffix('%').is_some_and(|n| is_digits(n, 1, 3));
        is_digits(hue, 1, usize::MAX) && percent(args[1]) && percent(args[2])
    });
    let word = raw.bytes().all(|b| b.is_ascii_alphabetic());
    if hex || rgb || hsl || word {
        raw.to_string()
    } else {
        String::new()
    }
}

/// `sanitizeRelayCssDeclaration` (`objects.js:367`).
fn sanitize_relay_css_declaration(value: &str, property: &str) -> String {
    let color = sanitize_relay_css_color(value);
    if color.is_empty() {
        color
    } else {
        format!("{property}:{color};")
    }
}

/// `fallbackEscapeHtml` (`objects.js:55`).
fn fallback_escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(ch),
        }
    }
    out
}

/// `sanitizeRelayBadge` (`objects.js:372`): a checked badge, or `""`.
fn sanitize_relay_badge(badge: &Value) -> Value {
    let color = |key: &str| {
        badge
            .get(key)
            .filter(|value| truthy(value))
            .map(|value| sanitize_relay_css_color(&js_to_string(value)))
            .filter(|color| !color.is_empty())
    };
    match badge {
        Value::String(text) => {
            let raw = text.trim_matches(is_js_space);
            if raw.is_empty() {
                json!("")
            } else if raw.contains(['<', '>']) {
                json!(filter_xss(raw))
            } else {
                json!(sanitize_url(raw, true))
            }
        }
        Value::Object(fields) => {
            let kind = fields
                .get("type")
                .filter(|t| truthy(t))
                .map(js_to_string)
                .unwrap_or_default()
                .to_lowercase();
            let src = fields.get("src").filter(|s| truthy(s));
            if kind == "img" || src.is_some() {
                let safe = src
                    .map(|s| sanitize_url(&js_to_string(s), true))
                    .unwrap_or_default();
                if safe.is_empty() {
                    return json!("");
                }
                let mut out = Map::new();
                out.insert("type".into(), json!("img"));
                out.insert("src".into(), json!(safe));
                if let Some(bg) = color("bgcolor") {
                    out.insert("bgcolor".into(), json!(bg));
                }
                return Value::Object(out);
            }
            if let Some(html) = fields.get("html").filter(|h| kind == "svg" && truthy(h)) {
                let safe = filter_xss(&js_to_string(html));
                return if safe.is_empty() {
                    json!("")
                } else {
                    json!({ "type": "svg", "html": safe })
                };
            }
            if let Some(text) = fields
                .get("text")
                .filter(|t| (kind == "text" || kind == "badge") && truthy(t))
            {
                let raw = match fields.get("rawText") {
                    Some(Value::String(raw)) => raw.clone(),
                    _ => js_to_string(text),
                };
                let mut out = Map::new();
                out.insert("type".into(), json!("text"));
                out.insert("text".into(), json!(fallback_escape_html(&raw)));
                out.insert("rawText".into(), json!(raw));
                if let Some(bg) = color("bgcolor") {
                    out.insert("bgcolor".into(), json!(bg));
                }
                if let Some(fg) = color("color") {
                    out.insert("color".into(), json!(fg));
                }
                return Value::Object(out);
            }
            json!("")
        }
        _ => json!(""),
    }
}

/// `sanitizeRelayBadges` (`objects.js:418`): an empty list becomes `""`.
fn sanitize_relay_badges(value: &Value) -> Value {
    match value {
        Value::String(text) => json!(filter_xss(text)),
        Value::Array(badges) => {
            let safe: Vec<Value> = badges
                .iter()
                .map(sanitize_relay_badge)
                .filter(|badge| badge != &json!(""))
                .collect();
            if safe.is_empty() {
                json!("")
            } else {
                Value::Array(safe)
            }
        }
        other => match sanitize_relay_badge(other) {
            badge if badge == json!("") => badge,
            badge => json!([badge]),
        },
    }
}

/// The badge and color part of `sanitizeRelayPayloadFields`
/// (`objects.js:433`); the hub checks the URL fields itself.
pub fn sanitize_relay_styles(payload: &mut Value) {
    for field in [
        "nameColor",
        "textColor",
        "backgroundColor",
        "highlightColor",
    ] {
        if let Some(value) = payload.get(field).filter(|v| truthy(v)).map(js_to_string) {
            payload[field] = json!(sanitize_relay_css_color(&value));
        }
    }
    for (field, property) in [
        ("backgroundNameColor", "background-color"),
        ("textNameColor", "color"),
    ] {
        if let Some(value) = payload.get(field).filter(|v| truthy(v)).map(js_to_string) {
            payload[field] = json!(sanitize_relay_css_declaration(&value, property));
        }
    }
    if let Some(badges) = payload.get("chatbadges").filter(|v| truthy(v)).cloned() {
        payload["chatbadges"] = sanitize_relay_badges(&badges);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_styles_match_the_0_2_7_sanitizer() {
        let mut payload = json!({
            "chatbadges": [],
            "nameColor": "#1E90FF",
            "textColor": "color: red;",
            "backgroundColor": "url(x)",
            "highlightColor": "rgba(1, 2, 3, .5)",
            "textNameColor": "hsl(-20deg, 50%, 40%)",
            "backgroundNameColor": "red;x",
        });
        sanitize_relay_styles(&mut payload);
        assert_eq!(payload["chatbadges"], json!(""));
        assert_eq!(payload["nameColor"], json!("#1E90FF"));
        assert_eq!(payload["textColor"], json!("red"));
        assert_eq!(payload["backgroundColor"], json!(""));
        assert_eq!(payload["highlightColor"], json!("rgba(1, 2, 3, .5)"));
        assert_eq!(
            payload["textNameColor"],
            json!("color:hsl(-20deg, 50%, 40%);")
        );
        assert_eq!(payload["backgroundNameColor"], json!(""));

        let mut badges = json!({ "chatbadges": [
            { "type": "img", "src": "https://img.example.test/b.png", "bgcolor": "#fff", "extra": 1 },
            { "type": "img", "src": "javascript:alert(1)" },
            { "type": "text", "text": "<VIP>", "color": "expression (x)" },
            { "type": "svg", "html": "<svg><script>x</script></svg>" },
            "  ",
            7,
        ]});
        sanitize_relay_styles(&mut badges);
        assert_eq!(
            badges["chatbadges"],
            json!([
                { "type": "img", "src": "https://img.example.test/b.png", "bgcolor": "#fff" },
                { "type": "text", "text": "&lt;VIP&gt;", "rawText": "<VIP>" },
                { "type": "svg", "html": filter_xss("<svg><script>x</script></svg>") },
            ])
        );
    }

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

    /// Expected values: `new URL(raw, "file:///app/background.html").href` in
    /// Node 24 for an http(s) result, else "" (the rule of `sanitizeXSSUrl`
    /// on a page that is not http).
    #[test]
    fn sanitize_url_matches_the_browser_url_parser() {
        let cases = [
            ("https://example.com", "https://example.com/"),
            ("HTTP://Example.COM/A/B", "http://example.com/A/B"),
            ("https://example.com:443/x", "https://example.com/x"),
            ("http://example.com:80", "http://example.com/"),
            ("http://example.com:8080/", "http://example.com:8080/"),
            ("https://example.com:0080/", "https://example.com:80/"),
            ("https://example.com:99999/", ""),
            ("https://example.com:12a/", ""),
            ("https://example.com:/p", "https://example.com/p"),
            ("https:example.com/path", "https://example.com/path"),
            ("https:///example.com", "https://example.com/"),
            (r"http:\example.com\a\b", "http://example.com/a/b"),
            ("https://a/b/../c", "https://a/c"),
            ("https://a/b/./c/.", "https://a/b/c/"),
            ("https://a/b/c/..", "https://a/b/"),
            ("https://a/%2e%2E/x", "https://a/x"),
            ("https://a/b/%2e", "https://a/b/"),
            ("https://a/{x}|^", "https://a/%7Bx%7D|%5E"),
            (
                "https://a/p?q={1}|^&x=ü#frag{}ü",
                "https://a/p?q={1}|^&x=%C3%BC#frag{}%C3%BC",
            ),
            ("https://a/ü/é", "https://a/%C3%BC/%C3%A9"),
            ("https://user:pa:ss@host/", "https://user:pa%3Ass@host/"),
            ("https://@host/", "https://host/"),
            ("https://:pw@host/", "https://:pw@host/"),
            ("https://us{er@ho@st/", "https://us%7Ber%40ho@st/"),
            ("https://ex%41mple.com/", "https://example.com/"),
            ("https://exa_mple.com/", "https://exa_mple.com/"),
            ("https://0x7f.1/", "https://127.0.0.1/"),
            ("https://127.0.0.1/", "https://127.0.0.1/"),
            ("https://2130706433/", "https://127.0.0.1/"),
            ("https://0177.0.0.01/", "https://127.0.0.1/"),
            ("https://1.2.3.4.5/", ""),
            ("https://256.1.1.1/", ""),
            ("https://1.2.3.256/", ""),
            ("https://example.com./", "https://example.com./"),
            ("https://xn--nxasmq6b.com/", "https://xn--nxasmq6b.com/"),
            ("https://exa%20mple.com/", ""),
            ("https://a.b/c?", "https://a.b/c?"),
            ("https://a.b/c#", "https://a.b/c#"),
            ("https://a.b?x", "https://a.b/?x"),
            ("https://a.b#y", "https://a.b/#y"),
            ("javascript:alert(1)", ""),
            ("mailto:a@b.c", ""),
            ("emote.png", ""),
            ("ftp://x/", ""),
            ("https:", ""),
            ("https://", ""),
            ("HtTpS://A.B/C%41", "https://a.b/C%41"),
            ("https://a.b/c%zz", "https://a.b/c%zz"),
            ("https://a.b/%", "https://a.b/%"),
            ("https://1.2.3/", "https://1.2.0.3/"),
            ("https://0x/", "https://0.0.0.0/"),
            ("https://foo.0x10/", ""),
            ("https://foo.09/", ""),
            ("https://a.b:65535/", "https://a.b:65535/"),
            ("https://a.b:65536/", ""),
        ];
        for (raw, expected) in cases {
            assert_eq!(sanitize_url(raw, false), expected, "input {raw}");
        }
    }

    /// The two documented differences: a browser writes an IDN host in
    /// punycode and keeps an IPv6 host; the core drops both links.
    #[test]
    fn sanitize_url_drops_idn_and_ipv6_hosts() {
        assert_eq!(sanitize_url("https://ドメイン.jp/", false), "");
        assert_eq!(sanitize_url("https://[::1]/", false), "");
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
