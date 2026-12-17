//! Legacy overlay pages drop the core's overlay settings frame (T195 port of
//! the T141 check). Each page entry runs its socket listener in headless Edge
//! through `tests/bench/legacy-frames.js`: a frame the page draws must write
//! to the DOM (the control), and each shape of the settings frame must write
//! nothing. Run: `cargo test --manifest-path
//! rust/crates/fixture-host/Cargo.toml --test overlay_legacy_frames -- --ignored`.

mod bench;

use serde_json::{json, Value};

fn page() -> bench::edge::Page {
    bench::pages::open(
        "/bench-legacy-frames.html",
        "typeof benchLegacyRun === 'function'",
    )
}

/// The DOM writes of entry `index` of `file` for a frame it draws (`draw`)
/// or a settings frame (`settings`).
fn writes(file: &str, index: usize, kind: &str, name: &str) -> Vec<Value> {
    let call = json!([file, index, kind, name]).to_string();
    page()
        .value(&format!("benchLegacyRun(...{call})"))
        .as_array()
        .cloned()
        .unwrap()
}

#[test]
#[ignore = "needs Edge"]
fn the_harness_detects_a_page_that_renders() {
    assert_eq!(
        page().value("benchLegacyHarness()"),
        json!(["call document.createElement()"])
    );
}

/// One listener of a page: its control frame draws, and the settings frame
/// in each of its three shapes draws nothing.
macro_rules! listener {
    ($name:ident, $file:literal, $index:literal, $draws:literal) => {
        mod $name {
            use super::writes;

            #[test]
            #[ignore = "needs Edge"]
            fn control_draws_its_frame() {
                assert_ne!(
                    writes($file, $index, "draw", $draws),
                    Vec::<serde_json::Value>::new()
                );
            }

            #[test]
            #[ignore = "needs Edge"]
            fn drops_the_settings_frame_string_id() {
                assert_eq!(
                    writes($file, $index, "settings", "string id"),
                    Vec::<serde_json::Value>::new()
                );
            }

            #[test]
            #[ignore = "needs Edge"]
            fn drops_the_settings_frame_null_id() {
                assert_eq!(
                    writes($file, $index, "settings", "null id"),
                    Vec::<serde_json::Value>::new()
                );
            }

            #[test]
            #[ignore = "needs Edge"]
            fn drops_the_settings_frame_old_shape() {
                assert_eq!(
                    writes($file, $index, "settings", "old shape"),
                    Vec::<serde_json::Value>::new()
                );
            }
        }
    };
}

listener!(events_html_1, "events.html", 0, "event");
listener!(dock_html_1, "dock.html", 0, "chat");
listener!(dock_html_2, "dock.html", 1, "chat");
listener!(hype_html_1, "hype.html", 0, "viewers");
listener!(battle_html_1, "battle.html", 0, "join");
listener!(battle_html_2, "battle.html", 1, "join");
listener!(emotes_html_1, "emotes.html", 0, "chat");
listener!(emotes_html_2, "emotes.html", 1, "chat");
listener!(games_html_1, "games.html", 0, "chat");
listener!(games_html_2, "games.html", 1, "chat");
listener!(featured_html_1, "featured.html", 0, "chat");
listener!(tipjar_html_1, "tipjar.html", 0, "donation");
listener!(tipjar_html_2, "tipjar.html", 1, "donation");
