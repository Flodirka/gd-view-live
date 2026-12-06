//! The EventSub mapping against 0.2.7. Each case in `parity/cases` holds
//! synthetic EventSub frames; its `.out.jsonl` is what 0.2.7 sends for them,
//! recorded from the repository root with
//! `node rust/crates/adapter-twitch/parity/eventsub.mjs rust/crates/adapter-twitch/parity/cases/<case>.json`.

mod common;

use gdv_adapter_twitch::chat::{Chat, Context};
use gdv_adapter_twitch::eventsub;
use gdv_core::kit::PayloadTexts;
use serde_json::Value;
use std::collections::HashSet;

fn run(name: &str) -> Vec<Value> {
    let case = common::load(name);
    let chat_settings = common::settings(&case);
    let directory = common::directory(&case);
    let subscriptions = HashSet::new();
    let texts = PayloadTexts::default();
    let mut chat = Chat::default();
    if let Some(names) = case["names"].as_object() {
        for (login, name) in names {
            chat.remember(login, name.as_str().unwrap());
        }
    }
    let ctx = Context {
        settings: &chat_settings,
        texts: &texts,
        directory: &directory,
        subscriptions: &subscriptions,
        now_ms: 1_700_000_000_000.0,
    };
    let mut out = Vec::new();
    for frame in case["frames"].as_array().unwrap() {
        if frame.pointer("/metadata/message_type") == Some(&Value::from("notification")) {
            out.extend(
                eventsub::notification(&frame["payload"], &ctx, &chat)
                    .into_iter()
                    .map(common::item),
            );
        }
    }
    out
}

fn check(name: &str) {
    common::check(name, run(name));
}

#[test]
fn signed_in_events_map_as_0_2_7_maps_them() {
    check("eventsub-signed-in");
}

#[test]
fn signed_out_bans_use_remembered_names() {
    check("eventsub-signed-out");
}

#[test]
fn text_only_mode_marks_event_payloads() {
    check("eventsub-text-only");
}

#[test]
fn hidden_events_keep_only_cheers() {
    check("eventsub-hide-events");
}
