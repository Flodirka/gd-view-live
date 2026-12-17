//! Checks the interface locale files against the code:
//! - every key the code uses exists in `desktop/locales/en.json`;
//! - every key in `en.json` is used;
//! - every message parses (placeholders and plurals);
//! - every other locale has only known keys, the same placeholders and an
//!   `other` plural branch;
//! - `languages.json` lists exactly the locale files.
//!
//! A key appears in code as a string literal: `_t('area.key')`, or
//! `_k('area.key')` in a table read later through `_t(variable)`, in the
//! Electron window; `locale.t("area.key")` or a `*_key: "area.key"` field in
//! the Rust window. Computed keys are not checked here.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../desktop")
}

/// One part of a parsed message, as `parseMessage` of `desktop/i18n.js` gives it.
enum Part {
    Text,
    Hash,
    Arg(String),
    Plural(String, BTreeMap<String, Vec<Part>>),
}

/// The message grammar of `desktop/i18n.js`: text, `#` inside a plural
/// branch, `{name}` and `{name, plural, selector {…} … other {…}}`.
struct Parser<'a> {
    text: &'a [char],
    pos: usize,
}

impl Parser<'_> {
    fn parse(message: &str) -> Result<Vec<Part>, String> {
        let chars: Vec<char> = message.chars().collect();
        let mut parser = Parser {
            text: &chars,
            pos: 0,
        };
        let parts = parser.parts(false)?;
        if parser.pos < chars.len() {
            return Err(format!("Unexpected }} at {}", parser.pos));
        }
        Ok(parts)
    }

    fn at(&self) -> Option<char> {
        self.text.get(self.pos).copied()
    }

    fn parts(&mut self, in_plural: bool) -> Result<Vec<Part>, String> {
        let mut out = Vec::new();
        let mut text = false;
        while let Some(c) = self.at() {
            match c {
                '}' => break,
                '#' if in_plural => {
                    if text {
                        out.push(Part::Text);
                    }
                    text = false;
                    out.push(Part::Hash);
                    self.pos += 1;
                }
                '{' => {
                    if text {
                        out.push(Part::Text);
                    }
                    text = false;
                    self.pos += 1;
                    out.push(self.argument()?);
                }
                _ => {
                    text = true;
                    self.pos += 1;
                }
            }
        }
        if text {
            out.push(Part::Text);
        }
        Ok(out)
    }

    fn skip_space(&mut self) {
        while self.at().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    /// `\s*([^,{}\s]+)\s*`
    fn word(&mut self) -> Result<String, String> {
        self.skip_space();
        let start = self.pos;
        while self
            .at()
            .is_some_and(|c| !matches!(c, ',' | '{' | '}') && !c.is_whitespace())
        {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(format!("Expected a name at {start}"));
        }
        let word = self.text[start..self.pos].iter().collect();
        self.skip_space();
        Ok(word)
    }

    fn argument(&mut self) -> Result<Part, String> {
        let name = self.word()?;
        if self.at() == Some('}') {
            self.pos += 1;
            return Ok(Part::Arg(name));
        }
        if self.at() != Some(',') {
            return Err(format!("Expected , or }} at {}", self.pos));
        }
        self.pos += 1;
        let kind = self.word()?;
        if kind != "plural" || self.at() != Some(',') {
            return Err(format!("Only plural arguments are supported: {name}"));
        }
        self.pos += 1;
        let mut branches = BTreeMap::new();
        loop {
            self.skip_space();
            if self.at() == Some('}') {
                self.pos += 1;
                break;
            }
            let selector = self.word()?;
            if self.at() != Some('{') {
                return Err(format!("Expected {{ after {selector}"));
            }
            self.pos += 1;
            let branch = self.parts(true)?;
            if self.at() != Some('}') {
                return Err(format!("Unclosed plural branch {selector}"));
            }
            self.pos += 1;
            branches.insert(selector, branch);
        }
        if !branches.contains_key("other") {
            return Err(format!("Plural needs an \"other\" branch: {name}"));
        }
        Ok(Part::Plural(name, branches))
    }
}

/// The placeholders of a message: `name`, or `name:plural`, also inside branches.
fn signature(parts: &[Part], out: &mut BTreeSet<String>) {
    for part in parts {
        match part {
            Part::Text | Part::Hash => {}
            Part::Arg(name) => {
                out.insert(name.clone());
            }
            Part::Plural(name, branches) => {
                out.insert(format!("{name}:plural"));
                for branch in branches.values() {
                    signature(branch, out);
                }
            }
        }
    }
}

fn message_signature(message: &Value) -> Result<String, String> {
    let text = message.as_str().ok_or("not a string")?;
    let mut out = BTreeSet::new();
    signature(&Parser::parse(text)?, &mut out);
    Ok(out.into_iter().collect::<Vec<_>>().join(","))
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Keys after each `opener` that stands at a word start (when `boundary`):
/// optional spaces, a quote from `quotes`, the key, the same quote.
fn literal_keys(text: &str, opener: &str, boundary: bool, quotes: &[char], keys: &mut Vec<String>) {
    let mut from = 0;
    while let Some(found) = text[from..].find(opener) {
        let at = from + found;
        from = at + opener.len();
        if boundary && text[..at].chars().next_back().is_some_and(word_char) {
            continue;
        }
        let rest = text[from..].trim_start();
        let Some(quote) = rest.chars().next().filter(|c| quotes.contains(c)) else {
            continue;
        };
        let body = &rest[1..];
        let end = body.find(['\'', '"']).unwrap_or(body.len());
        if end > 0 && body[end..].starts_with(quote) {
            keys.push(body[..end].to_string());
        }
    }
}

/// Used keys with the first file that uses each.
fn used_keys() -> BTreeMap<String, &'static str> {
    let mut used = BTreeMap::new();
    for file in ["app.js", "index.html"] {
        let text = std::fs::read_to_string(desktop().join(file)).unwrap();
        let mut keys = Vec::new();
        literal_keys(&text, "_t(", true, &['\'', '"'], &mut keys);
        literal_keys(&text, "_k(", true, &['\'', '"'], &mut keys);
        for key in keys {
            used.entry(key).or_insert(file);
        }
    }
    for file in [
        "../rust/crates/app/src/main.rs",
        "../rust/crates/app/src/shell.rs",
    ] {
        let text = std::fs::read_to_string(desktop().join(file)).unwrap();
        let mut keys = Vec::new();
        literal_keys(&text, "t(", true, &['"'], &mut keys);
        literal_keys(&text, "_key:", false, &['"'], &mut keys);
        for key in keys {
            used.entry(key).or_insert(file);
        }
    }
    used
}

fn read_locale(code: &str) -> Map<String, Value> {
    let path = desktop().join("locales").join(format!("{code}.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn message_keys(locale: &Map<String, Value>) -> impl Iterator<Item = &String> {
    locale.keys().filter(|key| *key != "_meta")
}

/// The locale codes of the files in `desktop/locales`, `languages.json` aside.
fn locale_files() -> Vec<String> {
    let mut codes: Vec<String> = std::fs::read_dir(desktop().join("locales"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "languages.json")
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .filter(|code| !code.is_empty() && code.chars().all(|c| word_char(c) || c == '-'))
        .collect();
    codes.sort();
    codes
}

#[test]
fn locale_files_match_the_code() {
    let mut problems = Vec::new();
    let english = read_locale("en");
    let used = used_keys();
    let defined: BTreeSet<&String> = message_keys(&english).collect();

    for (key, file) in &used {
        if !defined.contains(key) {
            problems.push(format!("missing in en.json: {key} (used in {file})"));
        }
    }
    for key in &defined {
        if !used.contains_key(*key) {
            problems.push(format!("unused in en.json: {key}"));
        }
    }

    let mut english_signatures = BTreeMap::new();
    for key in &defined {
        match message_signature(&english[*key]) {
            Ok(signature) => {
                english_signatures.insert((*key).clone(), signature);
            }
            Err(error) => problems.push(format!("invalid message en:{key}: {error}")),
        }
    }

    for code in locale_files().into_iter().filter(|code| code != "en") {
        let locale = read_locale(&code);
        if locale
            .get("_meta")
            .and_then(|meta| meta.get("name"))
            .is_none_or(|name| name.as_str().is_none_or(str::is_empty))
        {
            problems.push(format!("{code}.json has no _meta.name"));
        }
        for key in message_keys(&locale) {
            if !defined.contains(key) {
                problems.push(format!("unknown key in {code}.json: {key}"));
                continue;
            }
            match message_signature(&locale[key]) {
                Ok(signature) => {
                    let english = english_signatures.get(key).map_or("", String::as_str);
                    if signature != english {
                        problems.push(format!(
                            "placeholders differ in {code}:{key}: \"{signature}\" vs en \"{english}\""
                        ));
                    }
                }
                Err(error) => problems.push(format!("invalid message {code}:{key}: {error}")),
            }
        }
    }

    let files = locale_files();
    let listed: Value = serde_json::from_str(
        &std::fs::read_to_string(desktop().join("locales/languages.json")).unwrap(),
    )
    .unwrap();
    let mut listed: Vec<String> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|code| code.as_str().unwrap_or_default().to_string())
        .collect();
    listed.sort();
    if files != listed {
        problems.push(format!(
            "languages.json lists {listed:?} but the locale files are {files:?}"
        ));
    }
    if files.iter().any(|code| code == "qps") {
        problems.push("qps is the built-in pseudo-locale; remove qps.json".into());
    }

    assert!(
        problems.is_empty(),
        "{} localization problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
    assert!(defined.len() > 100, "en.json has {} keys", defined.len());
}

#[test]
fn the_message_grammar_matches_the_window_parser() {
    let sig = |text: &str| message_signature(&Value::from(text));
    assert_eq!(sig("Hello {name}").unwrap(), "name");
    assert_eq!(
        sig("{count, plural, one {# item of {total}} other {# items}}").unwrap(),
        "count:plural,total"
    );
    assert!(sig("{count, plural, one {# item}}")
        .unwrap_err()
        .contains("other"));
    assert!(sig("{count, select, a {x} other {y}}").is_err());
    assert!(sig("{name").is_err());
    assert!(sig("text } more").is_err());
    assert!(sig("{}").is_err());
}
