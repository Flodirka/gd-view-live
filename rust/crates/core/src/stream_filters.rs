//! Stream visibility is evaluated for both the local history and the overlay relay.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const KEY: &str = "stream_filters";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    Source(u64),
    Bots,
    Commands,
    Contains(String),
    Author(String),
    Shorter(usize),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub condition: Match,
    pub chat: bool,
    pub overlay: bool,
}

impl Rule {
    fn matches(&self, source: Option<u64>, payload: &Value) -> bool {
        let text = payload["chatmessage"].as_str().unwrap_or_default();
        match &self.condition {
            Match::Source(id) => source == Some(*id),
            Match::Bots => payload["bot"] == true,
            Match::Commands => text.trim_start().starts_with('!'),
            Match::Contains(words) => {
                let body = text.to_lowercase();
                words
                    .split(',')
                    .map(str::trim)
                    .any(|s| !s.is_empty() && body.contains(&s.to_lowercase()))
            }
            Match::Author(author) => author.split(',').map(str::trim).any(|name| {
                !name.is_empty()
                    && payload["chatname"]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase() == name.to_lowercase())
            }),
            Match::Shorter(min) => text.trim().chars().count() < *min,
        }
    }
}

pub fn visible(rules: &[Rule], source: Option<u64>, payload: &Value, overlay: bool) -> bool {
    rules
        .iter()
        .all(|rule| (rule.chat && (!overlay || rule.overlay)) || !rule.matches(source, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chat_off_always_hides_overlay_and_overlay_off_keeps_chat() {
        let message = json!({"chatname": "Ира", "chatmessage": "!Hello", "bot":true});
        for condition in [
            Match::Source(2),
            Match::Bots,
            Match::Commands,
            Match::Contains("other, HELLO".into()),
            Match::Author("ира".into()),
            Match::Shorter(7),
        ] {
            for chat in [true, false] {
                for overlay in [true, false] {
                    let rules = [Rule {
                        condition: condition.clone(),
                        chat,
                        overlay,
                    }];
                    assert_eq!(visible(&rules, Some(2), &message, false), chat);
                    assert_eq!(visible(&rules, Some(2), &message, true), chat && overlay);
                    assert!(visible(
                        &rules,
                        Some(1),
                        &json!({"chatmessage":"Normal message"}),
                        true
                    ));
                }
            }
        }
    }

    #[test]
    fn word_and_author_lists_trim_entries_and_ignore_empty_ones() {
        let hides = |condition: Match, name: &str, text: &str| {
            let rules = [Rule {
                condition,
                chat: true,
                overlay: false,
            }];
            let message = json!({ "chatname": name, "chatmessage": text });
            !visible(&rules, None, &message, true)
        };
        let words = || Match::Contains(" , BlOCked  ,,".into());
        assert!(hides(words(), "Viewer", "message with bLOCKED text"));
        assert!(!hides(words(), "Viewer", "allowed, with a comma"));
        let authors = || Match::Author("  MuTedViewer , ,".into());
        assert!(hides(authors(), "mUTEDviewer", "hello"));
        assert!(!hides(authors(), "mutedviewer2", "hello"));
        assert!(!hides(authors(), "", "hello"));
    }
}
