//! The saved source field: the channel the source reads. A source names one
//! channel by handle, legacy name, `UC…` id or channel address; never a
//! single broadcast, so each start finds the channel's current broadcast.

use gdv_core::adapter::{not_a_channel, SourceInput};
use gdv_core::CoreError;

/// A handle, legacy name or channel id: letters, digits, `_`, `-`, `.`.
fn is_channel_name(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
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

/// Read the saved field: a channel address, or a channel handle with or
/// without `@`.
pub fn parse(value: &str) -> Result<SourceInput, CoreError> {
    let value = value.trim();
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

    fn channel_of_text(value: &str) -> String {
        channel(&parse(value).unwrap()).unwrap()
    }

    #[test]
    fn handles_and_channel_addresses_name_the_channel() {
        assert_eq!(
            parse("@test_channel").unwrap(),
            SourceInput::Username("test_channel".into())
        );
        // An 11-character name is a handle, not a video id.
        assert_eq!(channel_of_text("abcdefghijk"), "abcdefghijk");
        assert_eq!(
            channel_of_text("youtube.com/@test_channel/live"),
            "test_channel"
        );
        assert_eq!(
            channel_of_text("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"),
            "UCabcdefghijklmnopqrstuv"
        );
        assert_eq!(
            channel_of_text("https://www.youtube.com/c/legacy_name"),
            "legacy_name"
        );
    }

    #[test]
    fn an_empty_field_and_broadcast_addresses_are_refused() {
        assert!(parse("  ").is_err());
        assert!(parse("two words").is_err());
        assert!(parse("https://example.com/@test_channel").is_err());
        assert!(parse("https://www.youtube.com/watch?v=abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/live/abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/shorts/abcdefghijk").is_err());
        assert!(parse("youtu.be/abcdefghijk").is_err());
        assert!(parse("https://www.youtube.com/feed/trending").is_err());
        assert!(channel(&SourceInput::Username(String::new())).is_err());
        assert!(channel(&SourceInput::VideoId("abcdefghijk".into())).is_err());
    }
}
