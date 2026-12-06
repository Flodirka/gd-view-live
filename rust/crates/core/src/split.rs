//! The send split: a message longer than the platform limit goes out as
//! parts, as 0.2.7 sends on Twitch (`buildTwitchMessageTextPlan` and
//! `buildTwitchChatSendPlan`, `app/sources/websocket/twitch.js` 3012-3047).
//! An adapter turns it on with declared send data ([`SendSplit`]); an
//! adapter that does not declare it keeps the cut.
//!
//! The limit counts code points (`Array.from` in 0.2.7), so a part never
//! ends inside a character and an emoji counts once.

use crate::adapter::SendSplit;

/// One part of a split message, with the text that is still unsent after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub text: String,
    /// What is left after this part, with the kept prefix; empty after the
    /// last part.
    pub remaining_text: String,
}

/// Split `text` into parts of at most `max` code points: at the last space
/// inside the limit, else at the limit; the space at the split is dropped.
fn split_plain(text: &str, max: usize) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut remaining: Vec<char> = text.chars().collect();
    while remaining.len() > max {
        let split_at = match remaining[..max].iter().rposition(|c| *c == ' ') {
            Some(at) if at > 0 => at,
            _ => max,
        };
        let part: String = remaining[..split_at].iter().collect();
        let skip = usize::from(remaining.get(split_at) == Some(&' '));
        remaining.drain(..split_at + skip);
        parts.push(Part {
            text: part,
            remaining_text: remaining.iter().collect(),
        });
    }
    if !remaining.is_empty() {
        parts.push(Part {
            text: remaining.iter().collect(),
            remaining_text: String::new(),
        });
    }
    parts
}

/// The body after a kept prefix: the prefix word (ASCII case ignored), then
/// whitespace or the end, then the body. `None` when the text does not start
/// with the prefix or the body is empty.
fn body_after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let word = prefix.trim_end();
    let head = text.get(..word.len())?;
    if word.is_empty() || !head.eq_ignore_ascii_case(word) {
        return None;
    }
    let rest = &text[word.len()..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let body = rest.trim_start_matches(char::is_whitespace);
    (!body.is_empty()).then_some(body)
}

/// The parts of `text` for a platform limit of `max` code points. A text
/// that starts with a kept prefix is split in its body, with the body limit
/// reduced by the prefix, and every part and every rest carries the prefix.
pub fn plan(text: &str, max: usize, split: &SendSplit) -> Vec<Part> {
    for prefix in &split.kept_prefixes {
        let Some(body) = body_after(text, prefix) else {
            continue;
        };
        let Some(body_max) = max
            .checked_sub(prefix.chars().count())
            .filter(|limit| *limit >= 1)
        else {
            break;
        };
        return split_plain(body, body_max)
            .into_iter()
            .map(|part| Part {
                text: format!("{prefix}{}", part.text),
                remaining_text: if part.remaining_text.is_empty() {
                    String::new()
                } else {
                    format!("{prefix}{}", part.remaining_text)
                },
            })
            .collect();
    }
    split_plain(text, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> SendSplit {
        SendSplit {
            kept_prefixes: vec!["/me ".into()],
        }
    }

    /// `[(text, remaining)]`, the form `node plan.js` prints.
    fn parts(text: &str, max: usize) -> Vec<(String, String)> {
        plan(text, max, &me())
            .into_iter()
            .map(|part| (part.text, part.remaining_text))
            .collect()
    }

    fn expect(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(text, rest)| (text.to_string(), rest.to_string()))
            .collect()
    }

    #[test]
    fn under_the_limit_is_one_part() {
        assert_eq!(parts("hello world", 500), expect(&[("hello world", "")]));
        assert!(parts("", 500).is_empty());
    }

    #[test]
    fn exactly_the_limit_is_one_part() {
        assert_eq!(parts("hello world", 11), expect(&[("hello world", "")]));
    }

    #[test]
    fn a_long_text_splits_at_the_last_space() {
        assert_eq!(
            parts("hello world", 10),
            expect(&[("hello", "world"), ("world", "")])
        );
        let long = format!("{} {}", "a".repeat(400), "b".repeat(300));
        let split = parts(&long, 500);
        assert_eq!(split.len(), 2);
        assert_eq!(split[0].0, "a".repeat(400));
        assert_eq!(split[1].0, "b".repeat(300));
    }

    #[test]
    fn a_long_word_with_no_space_splits_at_the_limit() {
        assert_eq!(
            parts("abcdefghijklmnop", 5),
            expect(&[
                ("abcde", "fghijklmnop"),
                ("fghij", "klmnop"),
                ("klmno", "p"),
                ("p", "")
            ])
        );
    }

    #[test]
    fn me_with_a_long_body_keeps_the_prefix_on_each_part() {
        assert_eq!(
            parts("/me aaa bbb ccc", 10),
            expect(&[
                ("/me aaa", "/me bbb ccc"),
                ("/me bbb", "/me ccc"),
                ("/me ccc", "")
            ])
        );
        assert_eq!(
            parts("/me abcdefghij", 8),
            expect(&[
                ("/me abcd", "/me efghij"),
                ("/me efgh", "/me ij"),
                ("/me ij", "")
            ])
        );
        assert_eq!(
            parts("/ME   x y z", 7),
            expect(&[("/me x", "/me y z"), ("/me y z", "")])
        );
        // No body, or no space after the word: a plain text.
        assert_eq!(parts("/me", 5), expect(&[("/me", "")]));
        assert_eq!(parts("/mex y", 4), expect(&[("/mex", "y"), ("y", "")]));
    }

    #[test]
    fn an_emoji_at_the_split_point_counts_once_and_stays_whole() {
        assert_eq!(
            parts("a b 😀😀 c", 5),
            expect(&[("a b", "😀😀 c"), ("😀😀 c", "")])
        );
        assert_eq!(
            parts("ab😀cd ef", 4),
            expect(&[("ab😀c", "d ef"), ("d ef", "")])
        );
    }

    #[test]
    fn without_kept_prefixes_me_is_plain_text() {
        let plain = SendSplit::default();
        let split = plan("/me aaa bbb ccc", 10, &plain);
        assert_eq!(split[0].text, "/me aaa");
        assert_eq!(split[1].text, "bbb ccc");
    }
}
