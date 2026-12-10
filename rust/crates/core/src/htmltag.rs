/// `escapeHtml` of the capture scripts (`twitch.js`, `youtube.html`): the
/// five characters that can open markup or end an attribute.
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

/// One pass of `parseTag`: text between tags and the tags themselves, in
/// source order. A sink decides what each part becomes.
pub trait TagSink {
    /// Text that is not inside a tag. It is not escaped here.
    fn text(&mut self, text: &str);
    /// One tag, with its name, its source text and whether it closes.
    fn tag(&mut self, name: &str, html: &str, closing: bool);
}

/// `parseTag` of the vendored library, calling `sink` for each part.
///
/// The walk is character by character, as in JS: a quote only opens inside a
/// tag and only when the characters before it are white space or `=`.
pub fn scan(html: &str, sink: &mut dyn TagSink) {
    let chars: Vec<char> = html.chars().collect();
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
                    sink.text(&slice_chars(&chars, last_pos, current_pos));
                    tag_start = Some(current_pos);
                    last_pos = current_pos;
                } else if c == '>' || current_pos + 1 == len {
                    sink.text(&slice_chars(&chars, last_pos, start));
                    let current_html = slice_chars(&chars, start, current_pos + 1);
                    let name = get_tag_name(&current_html);
                    let closing = current_html.starts_with("</");
                    sink.tag(&name, &current_html, closing);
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
        sink.text(&slice_chars(&chars, last_pos, len));
    }
}

// The tag parser of the vendored HTML filter, ported from the `parser`
// module of `thirdparty/xss.min.js` as bundled in `app/libs/objects.js`.
// One implementation serves the relay sanitizer (`sanitize::filter_xss`) and
// the text extraction the hub uses to compare own-reply copies
// (`hub::normalize_for_tracking`).

use crate::js::JS_SPACE;

/// `html.slice(a, b)` by character index.
pub fn slice_chars(chars: &[char], start: usize, end: usize) -> String {
    chars
        .get(start..end.min(chars.len()))
        .map(|part| part.iter().collect())
        .unwrap_or_default()
}

/// `getTagName` of the vendored parser.
pub fn get_tag_name(html: &str) -> String {
    let chars: Vec<char> = html.chars().collect();
    let raw = match chars.iter().position(|ch| JS_SPACE.contains(ch)) {
        None => slice_chars(&chars, 1, chars.len().saturating_sub(1)),
        Some(index) => slice_chars(&chars, 1, index + 1),
    };
    let mut name = raw.trim_matches(JS_SPACE).to_lowercase();
    if let Some(rest) = name.strip_prefix('/') {
        name = rest.to_string();
    }
    if let Some(rest) = name.strip_suffix('/') {
        name = rest.to_string();
    }
    name
}

/// `getAttrs` of the vendored library: the attribute text and the self-closing
/// flag of one tag.
pub fn get_attrs(html: &str) -> (String, bool) {
    let chars: Vec<char> = html.chars().collect();
    let Some(index) = chars.iter().position(|ch| JS_SPACE.contains(ch)) else {
        let closing = chars.len() >= 2 && chars[chars.len() - 2] == '/';
        return (String::new(), closing);
    };
    let end = chars.len().saturating_sub(1);
    let inner = if index + 1 > end {
        String::new()
    } else {
        slice_chars(&chars, index + 1, end)
    };
    let inner = inner.trim_matches(JS_SPACE);
    let closing = inner.ends_with('/');
    let inner = if closing {
        inner[..inner.chars().count() - 1].trim_matches(JS_SPACE)
    } else {
        inner
    };
    (inner.to_string(), closing)
}
/// `parseAttr` of the vendored library. Attribute names are lower-cased and
/// stripped of characters outside `[a-zA-Z0-9_:.-]`; a name that is left
/// empty is dropped.
pub fn parse_attr(html: &str) -> Vec<(String, String)> {
    // `html.replace(/\s|\n|\t/g, " ")` runs over the whole attribute text, so
    // every JS white space character is a space from here on.
    let chars: Vec<char> = html
        .chars()
        .map(|ch| if JS_SPACE.contains(&ch) { ' ' } else { ch })
        .collect();
    let mut ret: Vec<(String, String)> = Vec::new();
    let mut last_pos = 0usize;
    let mut last_mark_pos: Option<usize> = None;
    let mut tmp_name: Option<String> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if tmp_name.is_none() && c == '=' {
            tmp_name = Some(slice_chars(&chars, last_pos, i));
            last_pos = i + 1;
            last_mark_pos = match chars.get(last_pos) {
                Some('"') | Some('\'') => Some(last_pos),
                _ => find_next_quotation_mark(&chars, i + 1),
            };
            i += 1;
            continue;
        }
        if let Some(name) = tmp_name.clone() {
            if last_mark_pos == Some(i) {
                match chars.iter().skip(i + 1).position(|ch| *ch == c) {
                    Some(offset) => {
                        let j = i + 1 + offset;
                        let value = slice_chars(&chars, last_mark_pos.unwrap_or(0) + 1, j);
                        add_attr(&mut ret, &name, value.trim_matches(JS_SPACE));
                        tmp_name = None;
                        i = j;
                        last_pos = i + 1;
                        continue;
                    }
                    None => break,
                }
            }
        }
        if c == ' ' {
            if tmp_name.is_none() {
                match find_next_equal(&chars, i) {
                    None => {
                        let value = slice_chars(&chars, last_pos, i);
                        add_attr(&mut ret, &value, "");
                        tmp_name = None;
                        last_pos = i + 1;
                    }
                    Some(equal) => i = equal.saturating_sub(1),
                }
            } else {
                if find_before_equal(&chars, i.saturating_sub(1)).is_none() {
                    let value = slice_chars(&chars, last_pos, i);
                    let name = tmp_name.take().unwrap_or_default();
                    add_attr(
                        &mut ret,
                        &name,
                        strip_quote_wrap(value.trim_matches(JS_SPACE)),
                    );
                    last_pos = i + 1;
                }
            }
        }
        i += 1;
    }
    if last_pos < chars.len() {
        if tmp_name.is_none() {
            let value = slice_chars(&chars, last_pos, chars.len());
            add_attr(&mut ret, &value, "");
        } else {
            let value = slice_chars(&chars, last_pos, chars.len());
            let name = tmp_name.take().unwrap_or_default();
            add_attr(
                &mut ret,
                &name,
                strip_quote_wrap(value.trim_matches(JS_SPACE)),
            );
        }
    }
    ret
}

fn find_next_equal(chars: &[char], from: usize) -> Option<usize> {
    let mut index = from;
    while index < chars.len() {
        if chars[index] == ' ' {
            index += 1;
            continue;
        }
        return (chars[index] == '=').then_some(index);
    }
    None
}

fn find_before_equal(chars: &[char], from: usize) -> Option<usize> {
    let mut index = from;
    while index > 0 {
        if chars[index] == ' ' {
            index -= 1;
            continue;
        }
        return (chars[index] == '=').then_some(index);
    }
    None
}

fn find_next_quotation_mark(chars: &[char], from: usize) -> Option<usize> {
    let mut index = from;
    while index < chars.len() {
        if chars[index] == ' ' {
            index += 1;
            continue;
        }
        return matches!(chars[index], '"' | '\'').then_some(index);
    }
    None
}

/// `stripQuoteWrap`: drop a matching pair of quotes around the whole value.
pub fn strip_quote_wrap(text: &str) -> &str {
    let mut chars = text.chars();
    let first = chars.next();
    let last = chars.next_back();
    match (first, last) {
        (Some('"'), Some('"')) | (Some('\''), Some('\'')) => {
            let head = first.map(char::len_utf8).unwrap_or(0);
            let tail = last.map(char::len_utf8).unwrap_or(0);
            &text[head..text.len() - tail]
        }
        _ => text,
    }
}

fn add_attr(ret: &mut Vec<(String, String)>, name: &str, value: &str) {
    let cleaned: String = name
        .trim_matches(JS_SPACE)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '\\' | '_' | ':' | '.' | '-'))
        .collect();
    let name = cleaned.to_lowercase();
    if name.is_empty() {
        return;
    }
    ret.push((name, value.to_string()));
}

/// `StripTagBody.remove` of the vendored library, in UTF-16 code units.
pub fn remove_ranges(text: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let width = ch.len_utf16();
        let inside = ranges
            .iter()
            .any(|(start, end)| units >= *start && units < *end);
        if !inside {
            out.push(ch);
        }
        units += width;
    }
    out
}
