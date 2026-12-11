//! The saved source field: the channel the source reads. An API source takes
//! its channel from the Google sign-in and saves its name here, so the field
//! may start empty. A filled field names one channel by handle, `UC…` id or
//! channel address; never a single broadcast.

use gdv_core::adapter::{not_a_channel, SourceInput};
use gdv_core::CoreError;

/// A handle, legacy name or channel id: ASCII letters, digits, `_`, `-`,
/// `.`, and any other visible character, since a handle may use the letters
/// and marks of other scripts and the middle dot `·`.
fn is_channel_name(value: &str) -> bool {
    (1..=100).contains(&value.chars().count())
        && value.chars().all(|c| {
            if c.is_ascii() {
                c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
            } else {
                !c.is_whitespace() && !c.is_control()
            }
        })
}

/// A YouTube address, with `https://` added when the value has no scheme.
fn youtube_url(value: &str) -> Option<url::Url> {
    let lower = value.to_ascii_lowercase();
    let text = if lower.starts_with("http://") || lower.starts_with("https://") {
        value.to_string()
    } else if lower.contains("youtube.com/") {
        format!("https://{value}")
    } else {
        return None;
    };
    let url = url::Url::parse(&text).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    (host == "youtube.com" || host.ends_with(".youtube.com")).then_some(url)
}

/// The channel of a channel address (`/@…`, `/channel/…`, `/c/…`,
/// `/user/…`); `None` for any other address.
fn channel_of(url: &url::Url) -> Option<String> {
    let parts: Vec<&str> = url
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    match parts.as_slice() {
        [first, ..] if first.starts_with('@') && first.len() > 1 => {
            url::form_urlencoded::parse(&first.as_bytes()[1..])
                .map(|(key, _)| key.into_owned())
                .next()
        }
        ["channel" | "c" | "user", name, ..] => Some(name.to_string()),
        _ => None,
    }
    .filter(|name| is_channel_name(name))
}

/// Read the saved field: empty, a channel address, or a channel handle
/// with or without `@`.
pub fn parse(value: &str) -> Result<SourceInput, CoreError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(SourceInput::Username(String::new()));
    }
    if value.contains('/') || value.contains(':') {
        let url = youtube_url(value).ok_or_else(not_a_channel)?;
        channel_of(&url).ok_or_else(not_a_channel)?;
        return Ok(SourceInput::Url(url.to_string()));
    }
    let name = value.strip_prefix('@').unwrap_or(value);
    if is_channel_name(name) {
        Ok(SourceInput::Username(name.to_string()))
    } else {
        Err(not_a_channel())
    }
}

/// The channel of a parsed input.
#[cfg(feature = "dev-read-other-channel")]
pub fn channel(input: &SourceInput) -> Result<String, CoreError> {
    match input {
        SourceInput::Username(name) if is_channel_name(name) => Ok(name.clone()),
        SourceInput::Url(value) => youtube_url(value)
            .as_ref()
            .and_then(channel_of)
            .ok_or_else(not_a_channel),
        _ => Err(not_a_channel()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel_of_text(value: &str) -> Option<String> {
        match parse(value).unwrap() {
            SourceInput::Username(name) => Some(name),
            SourceInput::Url(address) => youtube_url(&address).as_ref().and_then(channel_of),
            SourceInput::VideoId(_) => None,
        }
    }

    #[test]
    fn handles_and_channel_addresses_name_the_channel() {
        assert_eq!(
            parse("@test_channel").unwrap(),
            SourceInput::Username("test_channel".into())
        );
        // An empty field waits for the channel of the sign-in.
        assert_eq!(parse("  ").unwrap(), SourceInput::Username(String::new()));
        // An 11-character name is a handle, not a video id.
        assert_eq!(
            channel_of_text("abcdefghijk").as_deref(),
            Some("abcdefghijk")
        );
        assert_eq!(
            channel_of_text("youtube.com/@test_channel/live").as_deref(),
            Some("test_channel")
        );
        assert_eq!(
            channel_of_text("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv").as_deref(),
            Some("UCabcdefghijklmnopqrstuv")
        );
    }

    /// A handle in another script, saved from the sign-in, reads back.
    #[test]
    fn handles_of_other_scripts_name_the_channel() {
        for handle in ["канал", "चैनल", "ab·cd"] {
            assert_eq!(
                parse(&format!("@{handle}")).unwrap(),
                SourceInput::Username(handle.into()),
                "{handle}"
            );
        }
        assert_eq!(
            channel_of_text("https://www.youtube.com/@%D0%BA%D0%B0%D0%BD%D0%B0%D0%BB").as_deref(),
            Some("канал")
        );
        assert!(parse("кан ал").is_err());
    }

    #[test]
    fn broadcast_addresses_are_refused() {
        assert!(parse("two words").is_err());
        assert!(parse("https://example.com/@test_channel").is_err());
        assert!(parse("https://www.youtube.com/watch?v=abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/live/abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/shorts/abcdefghijk").is_err());
        assert!(parse("youtu.be/abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/feed/trending").is_err());
    }
}
