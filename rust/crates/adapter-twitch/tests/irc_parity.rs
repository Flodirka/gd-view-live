//! The IRC mapping against the 0.2.7 chain. Each case in `parity/cases`
//! holds synthetic IRC lines; its `.out.jsonl` is what 0.2.7 sends for them,
//! recorded from the repository root with
//! `node rust/crates/adapter-twitch/parity/irc.mjs rust/crates/adapter-twitch/parity/cases/<case>.json`.

mod common;

use gdv_adapter_twitch::chat::{Chat, Context};
use gdv_adapter_twitch::irc;
use gdv_core::kit::PayloadTexts;
use serde_json::Value;
use std::collections::HashSet;

/// The mapping's output for every line of a case, in the form the harness
/// prints.
fn run(name: &str) -> Vec<Value> {
    let case = common::load(name);
    let chat_settings = common::settings(&case);
    let directory = common::directory(&case);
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
        out.extend(chat.line(&message, &ctx).map(common::item));
    }
    out
}

fn check(name: &str) {
    common::check(name, run(name));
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
