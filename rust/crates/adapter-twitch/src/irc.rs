//! IRC lines as tmi.js reads them (`app/shared/vendor/tmi.js`: `parser.msg`
//! 276, the tag pass of `handleMessage` 450-465). The mapping in `chat.rs`
//! reads tags in this form, so the 0.2.7 rules apply as written.

/// One tag value after the tmi.js tag pass.
#[derive(Debug, Clone, PartialEq)]
pub enum TagValue {
    /// An empty tag (`color=`).
    Null,
    /// `1` or `0`.
    Bool(bool),
    Text(String),
}

impl TagValue {
    /// JavaScript truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Text(text) => !text.is_empty(),
        }
    }

    /// The value as a string, when it is one.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// `String(value)` for a value that is truthy.
    pub fn js_string(&self) -> String {
        match self {
            Self::Null => "null".into(),
            Self::Bool(value) => value.to_string(),
            Self::Text(text) => text.clone(),
        }
    }

    /// `Number(value)`.
    pub fn js_number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(value) => f64::from(u8::from(*value)),
            Self::Text(text) => {
                let text = text.trim();
                if text.is_empty() {
                    0.0
                } else {
                    text.parse().unwrap_or(f64::NAN)
                }
            }
        }
    }
}

/// `Number.parseInt(value, 10)` of a string: optional sign and the leading
/// digits after white space.
pub fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    digits[..end]
        .parse::<i64>()
        .ok()
        .or(Some(i64::MAX))
        .map(|value| sign * value)
}

/// Tags in arrival order, as tmi.js keeps them in an object (the first
/// position of a key, its last value).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags(Vec<(String, TagValue)>);

impl Tags {
    pub fn get(&self, key: &str) -> Option<&TagValue> {
        self.0
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The value when it is a string.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(TagValue::text)
    }

    /// The value when it is a non-empty string (`tags[key] || …`).
    pub fn filled(&self, key: &str) -> Option<&str> {
        self.text(key).filter(|text| !text.is_empty())
    }

    pub fn truthy(&self, key: &str) -> bool {
        self.get(key).is_some_and(TagValue::truthy)
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    fn set(&mut self, key: &str, value: TagValue) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }
}

/// A parsed IRC line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IrcMessage {
    pub tags: Tags,
    /// The raw `badges`, `badge-info` and `emotes` tags; `None` when empty or
    /// absent. tmi.js parses these into objects; the mapping reads them here.
    pub badges: Option<String>,
    pub badge_info: Option<String>,
    pub emotes: Option<String>,
    pub prefix: Option<String>,
    pub command: String,
    pub params: Vec<String>,
}

impl IrcMessage {
    /// The channel login of the first parameter, without `#`.
    pub fn channel(&self) -> String {
        self.params
            .first()
            .map(|param| param.trim_start_matches('#').to_lowercase())
            .unwrap_or_default()
    }

    /// The second parameter (the trailing text of a chat line).
    pub fn text(&self) -> Option<&str> {
        self.params.get(1).map(String::as_str)
    }

    /// The nick of the prefix.
    pub fn nick(&self) -> &str {
        self.prefix
            .as_deref()
            .and_then(|prefix| prefix.split('!').next())
            .unwrap_or("")
    }
}

/// `_.unescapeIRC` (tmi.js 184).
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => {}
            Some(':') => out.push(';'),
            Some('r') => {}
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Parse one line (`parser.msg`, then the tag pass of `handleMessage`).
pub fn parse(line: &str) -> Option<IrcMessage> {
    let line = line.trim_end_matches(['\r', '\n']);
    let mut message = IrcMessage::default();
    let mut rest = line;
    if let Some(tagged) = rest.strip_prefix('@') {
        let (raw, after) = tagged.split_once(' ')?;
        for tag in raw.split(';') {
            let (key, value) = tag.split_once('=').unwrap_or((tag, ""));
            let value = match key {
                "badges" => {
                    message.badges = Some(value.to_string()).filter(|v| !v.is_empty());
                    continue;
                }
                "badge-info" => {
                    message.badge_info = Some(value.to_string()).filter(|v| !v.is_empty());
                    continue;
                }
                "emotes" => {
                    message.emotes = Some(value.to_string()).filter(|v| !v.is_empty());
                    continue;
                }
                // Read as they arrive.
                "emote-sets" | "ban-duration" | "bits" => TagValue::Text(value.to_string()),
                _ if value.is_empty() => TagValue::Null,
                _ if value == "1" => TagValue::Bool(true),
                _ if value == "0" => TagValue::Bool(false),
                _ => TagValue::Text(unescape(value)),
            };
            message.tags.set(key, value);
        }
        rest = after;
    }
    rest = rest.trim_start_matches(' ');
    if let Some(prefixed) = rest.strip_prefix(':') {
        let (prefix, after) = prefixed.split_once(' ')?;
        message.prefix = Some(prefix.to_string());
        rest = after.trim_start_matches(' ');
    }
    let (command, mut rest) = rest.split_once(' ').unwrap_or((rest, ""));
    if command.is_empty() {
        return None;
    }
    message.command = command.to_string();
    loop {
        rest = rest.trim_start_matches(' ');
        if rest.is_empty() {
            break;
        }
        if let Some(trailing) = rest.strip_prefix(':') {
            message.params.push(trailing.to_string());
            break;
        }
        let (param, after) = rest.split_once(' ').unwrap_or((rest, ""));
        message.params.push(param.to_string());
        rest = after;
    }
    Some(message)
}

/// The entries of a complex tag (`parseComplexTag`, tmi.js 213): `key/value`
/// pairs split at `,`, one entry per key at its first position with its last
/// value; a missing value is `None`.
pub fn complex_entries(raw: &str) -> Vec<(String, Option<String>)> {
    let mut entries: Vec<(String, Option<String>)> = Vec::new();
    for part in raw.split(',') {
        let mut fields = part.split('/');
        let key = fields.next().unwrap_or("").to_string();
        let value = fields
            .next()
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        match entries.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = value,
            None => entries.push((key, value)),
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tagged_line_reads_as_tmi_reads_it() {
        let message = parse(
            "@badges=moderator/1,subscriber/12;color=;display-name=Viewer\\sOne;mod=1;subscriber=0;bits=1 :viewer_one!viewer_one@viewer_one.tmi.twitch.tv PRIVMSG #Test_Channel :hi there :)",
        )
        .unwrap();
        assert_eq!(message.badges.as_deref(), Some("moderator/1,subscriber/12"));
        assert_eq!(message.tags.get("color"), Some(&TagValue::Null));
        assert_eq!(message.tags.text("display-name"), Some("Viewer One"));
        assert_eq!(message.tags.get("mod"), Some(&TagValue::Bool(true)));
        assert_eq!(message.tags.get("subscriber"), Some(&TagValue::Bool(false)));
        // `bits` is never converted.
        assert_eq!(message.tags.text("bits"), Some("1"));
        assert_eq!(message.nick(), "viewer_one");
        assert_eq!(message.command, "PRIVMSG");
        assert_eq!(message.channel(), "test_channel");
        assert_eq!(message.text(), Some("hi there :)"));
    }

    #[test]
    fn a_line_without_tags_or_prefix_reads_its_params() {
        let ping = parse("PING :tmi.twitch.tv").unwrap();
        assert_eq!(ping.command, "PING");
        assert_eq!(ping.params, vec!["tmi.twitch.tv"]);
        let clear = parse(":tmi.twitch.tv CLEARCHAT #test_channel").unwrap();
        assert_eq!(clear.params, vec!["#test_channel"]);
        assert!(parse("").is_none());
    }

    #[test]
    fn complex_tags_keep_first_position_and_last_value() {
        assert_eq!(
            complex_entries("subscriber/1,moderator,subscriber/12"),
            vec![
                ("subscriber".to_string(), Some("12".to_string())),
                ("moderator".to_string(), None),
            ]
        );
    }

    #[test]
    fn parse_int_reads_leading_digits() {
        assert_eq!(parse_int(" 42abc"), Some(42));
        assert_eq!(parse_int("-3"), Some(-3));
        assert_eq!(parse_int("abc"), None);
    }
}
