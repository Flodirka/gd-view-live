//! The mapping against what the 0.2.7 page sends for the same Data API
//! answers: each case in `parity/cases` and the `.out.jsonl` that
//! `parity/youtube.mjs` recorded for it from the shipped page code.

use gdv_adapter_youtube::chat::{map, ChatSettings, Context, NewItems, Out};
use gdv_adapter_youtube::stickers::Stickers;
use gdv_core::kit::PayloadTexts;
use serde_json::{json, Value};
use std::path::PathBuf;

fn case_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity/cases")
        .join(name)
}

fn flag(settings: &Value, key: &str) -> bool {
    settings.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The items the adapter sends for a case's answers, in the harness form.
fn run(name: &str) -> Vec<Value> {
    let case: Value =
        serde_json::from_str(&std::fs::read_to_string(case_path(&format!("{name}.json"))).unwrap())
            .unwrap();
    let settings = &case["settings"];
    let settings = ChatSettings {
        text_only: flag(settings, "textonlymode"),
        no_sub_color: flag(settings, "nosubcolor"),
        member_chat_only: flag(settings, "memberchatonly"),
        limited_member_chat: flag(settings, "limitedyoutubememberchat"),
    };
    let stickers: Stickers = case["stickers"]
        .as_object()
        .map(|list| {
            list.iter()
                .map(|(id, address)| (id.clone(), address.as_str().unwrap().to_string()))
                .collect()
        })
        .unwrap_or_default();
    let texts = PayloadTexts::default();
    let ctx = Context {
        settings: &settings,
        texts: &texts,
        shorts: flag(&case, "shorts"),
        video_id: case["videoId"].as_str().unwrap(),
        stickers: &stickers,
    };
    let mut new_items = NewItems::default();
    let mut got = Vec::new();
    for answer in case["answers"].as_array().unwrap() {
        for item in answer["items"].as_array().unwrap() {
            let out = map(item, &ctx);
            let deletions = !out.is_empty() && out.iter().all(|out| matches!(out, Out::Delete(_)));
            if deletions || new_items.take(item) {
                got.extend(out.into_iter().map(|out| match out {
                    Out::Message(payload) => json!({ "message": payload }),
                    Out::Delete(data) => json!({ "delete": data }),
                }));
            }
        }
    }
    got
}

fn check(name: &str) {
    let want: Vec<Value> = std::fs::read_to_string(case_path(&format!("{name}.out.jsonl")))
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let got = run(name);
    for (index, (got, want)) in got.iter().zip(want.iter()).enumerate() {
        assert_eq!(got, want, "{name}: item {index}");
    }
    assert_eq!(got.len(), want.len(), "{name}: item count");
}

#[test]
fn chat_lines() {
    check("chat-lines");
}

#[test]
fn chat_text_only() {
    check("chat-text-only");
}

#[test]
fn chat_member_only() {
    check("chat-member-only");
}

#[test]
fn events() {
    check("events");
}

#[test]
fn events_text_only() {
    check("events-text-only");
}
