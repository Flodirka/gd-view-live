//! Interface text from `desktop/locales`: flat `area.element` keys, the same
//! files the 0.2.7 window reads. A key that the chosen language lacks falls
//! back to English, and a key that English lacks shows as the key.
//!
//! The shell texts have no placeholders, so ICU messages are not parsed here.

use serde_json::{Map, Value};

const SOURCE: &str = "en";
const CATALOGS: [(&str, &str); 2] = [
    (SOURCE, include_str!("../../../../desktop/locales/en.json")),
    ("ru", include_str!("../../../../desktop/locales/ru.json")),
];

pub struct Locale {
    code: &'static str,
    chosen: Map<String, Value>,
    english: Map<String, Value>,
}

impl Locale {
    /// The locale for a language code. An unknown code gives English, as in 0.2.7.
    pub fn new(code: &str) -> Self {
        let (code, text) = CATALOGS
            .iter()
            .find(|(known, _)| *known == code)
            .copied()
            .unwrap_or(CATALOGS[0]);
        Self {
            code,
            chosen: parse(text),
            english: parse(CATALOGS[0].1),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn t(&self, key: &str) -> String {
        self.lookup(key).unwrap_or(key).to_string()
    }

    pub(crate) fn lookup(&self, key: &str) -> Option<&str> {
        [&self.chosen, &self.english]
            .iter()
            .find_map(|catalog| catalog.get(key).and_then(Value::as_str))
    }
}

fn parse(text: &str) -> Map<String, Value> {
    match serde_json::from_str(text) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_language_then_english_then_key() {
        let ru = Locale::new("ru");
        assert_eq!(ru.code(), "ru");
        assert_eq!(ru.t("shell.settings"), "Настройки");
        assert_eq!(ru.t("no.such_key"), "no.such_key");
        let unknown = Locale::new("xx");
        assert_eq!(unknown.code(), "en");
        assert_eq!(unknown.t("shell.settings"), "Settings");
    }

    /// The OAuth result page texts exist in both languages.
    #[test]
    fn the_signin_page_texts_are_translated() {
        let (en, ru) = (Locale::new("en"), Locale::new("ru"));
        for key in ["shell.signin_done", "shell.signin_failed"] {
            assert_ne!(en.t(key), key);
            assert_ne!(ru.t(key), en.t(key), "{key} missing in ru.json");
        }
    }

    #[test]
    fn every_catalog_parses() {
        for (code, text) in CATALOGS {
            assert!(parse(text).len() > 1, "{code} does not parse");
        }
    }
}
