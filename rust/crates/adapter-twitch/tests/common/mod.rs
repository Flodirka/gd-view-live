//! Case loading shared by the parity tests: a case in `parity/cases` and the
//! `.out.jsonl` that the 0.2.7 harness recorded for it.

#![allow(dead_code)]

use gdv_adapter_twitch::chat::{ChatSettings, Out};
use gdv_adapter_twitch::directory::{badge_set, Directory, UserInfo};
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn case_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity/cases")
        .join(name)
}

pub fn flag(settings: &Value, key: &str) -> bool {
    settings.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A case file.
pub fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(case_path(&format!("{name}.json"))).unwrap())
        .unwrap()
}

/// The settings the mapping reads, from a case's `settings`.
pub fn settings(case: &Value) -> ChatSettings {
    let settings = &case["settings"];
    ChatSettings {
        text_only: flag(settings, "textonlymode"),
        hide_events: flag(settings, "hideevents"),
        exclude_replying_to: flag(settings, "excludeReplyingTo"),
        watch_streaks: flag(settings, "showtwitchwatchstreaks"),
        member_chat_only: flag(settings, "memberchatonly"),
        limited_member_chat: flag(settings, "limitedtwitchmemberchat"),
    }
}

/// The Helix answers a case gives.
pub fn directory(case: &Value) -> Directory {
    let mut directory = Directory::default();
    directory.signed_in = case["signedIn"].as_bool().unwrap_or(false);
    if let Some(users) = case["users"].as_object() {
        for (login, user) in users {
            directory.add_login(login, UserInfo::from_helix(user));
        }
    }
    if let Some(badges) = case.get("badges").filter(|_| directory.signed_in) {
        directory.badges = Some((badge_set(&badges["global"]), badge_set(&badges["channel"])));
    }
    directory
}

/// One item in the form the harness prints.
pub fn item(out: Out) -> Value {
    match out {
        Out::Message(payload) => json!({ "message": payload }),
        Out::Delete(data) => json!({ "delete": data }),
    }
}

pub fn expected(name: &str) -> Vec<Value> {
    std::fs::read_to_string(case_path(&format!("{name}.out.jsonl")))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub fn check(name: &str, got: Vec<Value>) {
    let want = expected(name);
    for (index, (got, want)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "{name}: item {index}");
    }
    assert_eq!(got.len(), want.len(), "{name}: item count");
}
