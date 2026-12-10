//! The saved source field (`input.parse` of `app/platforms/youtube.js`) and
//! the target a source start looks up from it.

use gdv_core::adapter::{not_a_channel, SourceInput};
use gdv_core::CoreError;

/// What a source start looks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The signed-in account's own channel.
    Mine,
    /// A channel by handle (without `@`), legacy name or `UC…` id.
    Channel(String),
    /// One broadcast by its video id.
    Video(String),
}

/// A source start's target, and whether the source is a Shorts source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub target: Target,
    pub shorts: bool,
}

fn is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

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
    } else if lower.contains("youtube.com/") || lower.starts_with("youtu.be/") {
        format!("https://{value}")
    } else {
        return None;
    };
    let url = url::Url::parse(&text).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let ours = host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "youtu.be"
        || host == "www.youtu.be";
    ours.then_some(url)
}

/// Read the saved field: an address, an 11-character video id, or a channel
/// handle with or without `@`. An empty field is the signed-in channel.
pub fn parse(value: &str) -> Result<SourceInput, CoreError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(SourceInput::Username(String::new()));
    }
    if value.contains('/') || value.contains(':') {
        let url = youtube_url(value).ok_or_else(not_a_channel)?;
        resolve(&url).ok_or_else(not_a_channel)?;
        return Ok(SourceInput::Url(url.to_string()));
    }
    if is_video_id(value) {
        return Ok(SourceInput::VideoId(value.to_string()));
    }
    let name = value.strip_prefix('@').unwrap_or(value);
    if is_channel_name(name) {
        Ok(SourceInput::Username(name.to_string()))
    } else {
        Err(not_a_channel())
    }
}

/// The target of a YouTube address: a video id first (`v=`, `youtu.be/…`,
/// `/live/…`, `/shorts/…`, `/embed/…`), else a channel (`/@…`,
/// `/channel/…`, `/c/…`, `/user/…`).
fn resolve(url: &url::Url) -> Option<Resolved> {
    let parts: Vec<&str> = url
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    let shorts = parts.contains(&"shorts") || url.query_pairs().any(|(key, _)| key == "shorts");
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let video = url
        .query_pairs()
        .find(|(key, _)| key == "v")
        .map(|(_, value)| value.into_owned())
        .or_else(|| match parts.as_slice() {
            [id, ..] if host.ends_with("youtu.be") => Some(id.to_string()),
            ["live" | "shorts" | "embed", id, ..] => Some(id.to_string()),
            _ => None,
        })
        .filter(|id| is_video_id(id));
    if let Some(id) = video {
        return Some(Resolved {
            target: Target::Video(id),
            shorts,
        });
    }
    let channel = match parts.as_slice() {
        [first, ..] if first.starts_with('@') && first.len() > 1 => {
            let decoded = url::form_urlencoded::parse(&first.as_bytes()[1..])
                .map(|(key, _)| key.into_owned())
                .next()
                .unwrap_or_default();
            Some(decoded)
        }
        ["channel" | "c" | "user", name, ..] => Some(name.to_string()),
        _ => None,
    }
    .filter(|name| is_channel_name(name))?;
    Some(Resolved {
        target: Target::Channel(channel),
        shorts,
    })
}

/// The target of a parsed input.
pub fn target(input: &SourceInput) -> Result<Resolved, CoreError> {
    match input {
        SourceInput::VideoId(id) if is_video_id(id) => Ok(Resolved {
            target: Target::Video(id.clone()),
            shorts: false,
        }),
        SourceInput::Username(name) if name.is_empty() => Ok(Resolved {
            target: Target::Mine,
            shorts: false,
        }),
        SourceInput::Username(name) if is_channel_name(name) => Ok(Resolved {
            target: Target::Channel(name.clone()),
            shorts: false,
        }),
        SourceInput::Url(value) => youtube_url(value)
            .as_ref()
            .and_then(resolve)
            .ok_or_else(not_a_channel),
        _ => Err(not_a_channel()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target_of(value: &str) -> Resolved {
        target(&parse(value).unwrap()).unwrap()
    }

    #[test]
    fn handles_ids_and_empty_input_parse() {
        assert_eq!(
            parse("@test_channel").unwrap(),
            SourceInput::Username("test_channel".into())
        );
        assert_eq!(
            parse("abcdefghijk").unwrap(),
            SourceInput::VideoId("abcdefghijk".into())
        );
        assert_eq!(parse("  ").unwrap(), SourceInput::Username(String::new()));
        assert_eq!(target_of("").target, Target::Mine);
        assert!(parse("two words").is_err());
        assert!(parse("https://example.com/@test_channel").is_err());
    }

    #[test]
    fn addresses_name_a_video_or_a_channel() {
        assert_eq!(
            target_of("https://www.youtube.com/watch?v=abcdefghijk").target,
            Target::Video("abcdefghijk".into())
        );
        assert_eq!(
            target_of("youtu.be/abcdefghijk").target,
            Target::Video("abcdefghijk".into())
        );
        assert_eq!(
            target_of("https://www.youtube.com/live/abcdefghijk?si=x").target,
            Target::Video("abcdefghijk".into())
        );
        assert_eq!(
            target_of("youtube.com/@test_channel/live").target,
            Target::Channel("test_channel".into())
        );
        assert_eq!(
            target_of("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv").target,
            Target::Channel("UCabcdefghijklmnopqrstuv".into())
        );
        assert!(parse("https://www.youtube.com/feed/trending").is_err());
    }

    #[test]
    fn a_shorts_address_marks_the_source() {
        let resolved = target_of("https://www.youtube.com/shorts/abcdefghijk");
        assert_eq!(resolved.target, Target::Video("abcdefghijk".into()));
        assert!(resolved.shorts);
        assert!(!target_of("https://www.youtube.com/watch?v=abcdefghijk").shorts);
    }
}
