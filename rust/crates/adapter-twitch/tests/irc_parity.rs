//! The IRC mapping against the 0.2.7 chain. Each case in `parity/cases`
//! holds synthetic IRC lines; its `.out.jsonl` is what 0.2.7 sends for them,
//! recorded from the repository root with
//! `node rust/crates/adapter-twitch/parity/irc.mjs rust/crates/adapter-twitch/parity/cases/<case>.json`.

use gdv_adapter_twitch::chat::{Chat, ChatSettings, Context, Out};
use gdv_adapter_twitch::directory::{badge_set, Directory, UserInfo};
use gdv_adapter_twitch::irc;
use gdv_core::kit::PayloadTexts;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

fn case_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity/cases")
        .join(name)
}

fn flag(settings: &Value, key: &str) -> bool {
    settings.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The mapping's output for every line of a case, in the form the harness
/// prints.
fn run(name: &str) -> Vec<Value> {
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string(case_path(&format!("{name}.json"))).unwrap())
            .unwrap();
    let settings = &case["settings"];
    let chat_settings = ChatSettings {
        text_only: flag(settings, "textonlymode"),
        hide_events: flag(settings, "hideevents"),
        exclude_replying_to: flag(settings, "excludeReplyingTo"),
        watch_streaks: flag(settings, "showtwitchwatchstreaks"),
        member_chat_only: flag(settings, "memberchatonly"),
        limited_member_chat: flag(settings, "limitedtwitchmemberchat"),
    };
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
    let subscriptions: HashSet<String> = case["activeSubscriptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let texts = PayloadTexts::default();
    let mut chat = Chat::default();
    let mut out = Vec::new();
    for line in case["lines"].as_array().unwrap() {
        let message = irc::parse(line.as_str().unwrap()).unwrap();
        let ctx = Context {
            settings: &chat_settings,
            texts: &texts,
            directory: &directory,
            subscriptions: &subscriptions,
            now_ms: 1_700_000_000_000.0,
        };
        match chat.line(&message, &ctx) {
            Some(Out::Message(payload)) => out.push(json!({ "message": payload })),
            Some(Out::Delete(data)) => out.push(json!({ "delete": data })),
            None => {}
        }
    }
    out
}

fn expected(name: &str) -> Vec<Value> {
    std::fs::read_to_string(case_path(&format!("{name}.out.jsonl")))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn check(name: &str) {
    let got = run(name);
    let want = expected(name);
    for (index, (got, want)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "{name}: item {index}");
    }
    assert_eq!(got.len(), want.len(), "{name}: item count");
}

#[test]
fn signed_out_lines_map_as_0_2_7_maps_them() {
    check("irc-signed-out");
}

#[test]
fn signed_in_lines_carry_avatars_badges_and_source() {
    check("irc-signed-in");
}

#[test]
fn text_only_mode_keeps_literal_text() {
    check("irc-text-only");
}

#[test]
fn member_only_reply_and_event_filters_apply() {
    check("irc-filters");
}

#[test]
fn irc_copies_of_active_eventsub_events_are_skipped() {
    check("irc-eventsub-active");
}
