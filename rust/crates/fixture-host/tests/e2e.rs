//! End-to-end scenarios (T195). Each starts its processes with a clean
//! profile: the fixture host (the core with test control, both adapters on
//! their stand-ins) or the built app, and opens the overlay page in headless
//! Edge. Run: `cargo test --manifest-path rust/crates/fixture-host/Cargo.toml
//! --test e2e -- --ignored`.

mod bench;

use bench::edge::{edge, Page};
use bench::host::{overlay_url, window_socket, App, Host};
use bench::{fixture_params, wait_for};
use gdv_core::testkit::obs::{send, Server};
use serde_json::{json, Value};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);
/// The start of each platform's icon path and its mark color in the overlay
/// look (`app/shared/platform-look.js`).
const TWITCH_LOOK: (&str, &str) = ("M4 2h18v13", "rgb(169, 112, 255)");
const YOUTUBE_LOOK: (&str, &str) = ("M22 7s", "rgb(255, 68, 68)");

/// Overlay widget settings of the scenarios: rows without an entry animation.
fn widget() -> Value {
    json!({ "chat": { "limit": 8, "animation": "None" } })
}

/// The rows of the chat overlay: author, whole text, icon path, icon color
/// and text color.
const ROWS: &str = r#"Array.from(document.querySelectorAll('.gdv-list > *')).map(row => {
    const icon = row.querySelector('.gdv-platform');
    const path = icon && icon.querySelector('path');
    const name = row.querySelector('.gdv-name');
    return {
        name: name ? name.textContent : null,
        text: row.textContent,
        icon: path ? path.getAttribute('d') : null,
        mark: icon ? getComputedStyle(icon).color : null,
        color: getComputedStyle(row).color
    };
})"#;

fn rows(page: &mut Page) -> Vec<Value> {
    page.value(ROWS).as_array().cloned().unwrap_or_default()
}

/// Wait for a row whose text contains `text`; returns it.
fn row_with(page: &mut Page, text: &str) -> Value {
    let mut seen = Vec::new();
    wait_for(&format!("overlay row {text:?}"), WAIT, || {
        seen = rows(page);
        seen.iter()
            .find(|row| row["text"].as_str().unwrap_or("").contains(text))
            .cloned()
    })
    .unwrap_or_else(|error| panic!("{error}; rows: {seen:?}"))
}

/// Open the overlay page and wait until it has its settings and has joined
/// the relay: the page fetches its settings at load and again when its relay
/// socket opens, right after the join.
fn open_overlay(url: &str) -> Page {
    let mut page = edge().open(url);
    let joined = page.wait(
        "overlay joined",
        r#"document.querySelector('.gdv-chat') &&
           performance.getEntriesByType('resource').filter(e => e.name.includes('/settings/')).length >= 2"#,
        WAIT,
    );
    if let Err(error) = joined {
        let state = page.eval(
            "({ url: location.href, body: document.body && document.body.innerHTML.slice(0, 300), \
               resources: performance.getEntriesByType('resource').map(e => e.name) })",
        );
        panic!("{error}; page: {state:?}");
    }
    page
}

fn assert_look(row: &Value, look: (&str, &str)) {
    assert!(
        row["icon"].as_str().unwrap_or("").starts_with(look.0),
        "platform icon: {row}"
    );
    assert_eq!(row["mark"], json!(look.1), "platform color: {row}");
}

/// An IRC chat line of the synthetic viewer in the fixtures' channel.
fn irc_line(id: u32, text: &str) -> String {
    format!(
        "@badge-info=;badges=;color=#1E90FF;display-name=Viewer_One;emotes=;id=0b1c2d3e-0000-4000-8000-0000000009{id:02};mod=0;room-id=1001;subscriber=0;tmi-sent-ts=1700000001000;turbo=0;user-id=2001;user-type= :viewer_one!viewer_one@viewer_one.tmi.twitch.tv PRIVMSG #test_channel :{text}"
    )
}

/// The signed-in Twitch source of the reply fixture; returns its source id.
fn twitch_source(host: &mut Host) -> u64 {
    let params = fixture_params("fixtures-twitch/twitch-api-reply.json", "twitch_source");
    host.call("twitch_source", params)["source"]
        .as_u64()
        .unwrap()
}

fn twitch_say(host: &mut Host, line: String) {
    host.call("twitch_frames", json!({ "chat": [line] }));
}

/// The built app starts with a clean profile, serves the overlay page it
/// ships, and its relay brings a chat frame to that page.
#[test]
#[ignore = "end-to-end: needs the built app and Edge"]
fn scenario_0_built_app_serves_the_overlay_and_relays_chat() {
    let room = "bench_room";
    let app = App::start(json!({
        "schema_version": 1,
        "streamID": room,
        "overlay_widgets": { "w1": widget() },
    }));
    let mut page = open_overlay(&overlay_url(app.overlay, &app.token, room, app.relay, "w1"));
    let mut feed = window_socket(app.relay, room);
    feed.send_json(&json!({ "chatname": "Bench_Viewer", "chatmessage": "from the relay", "type": "twitch", "out": 4 }))
        .unwrap();
    let row = row_with(&mut page, "from the relay");
    assert_eq!(row["name"], json!("Bench_Viewer"));
    assert_look(&row, TWITCH_LOOK);
}

/// Scenario 1: a stand-in Twitch chat message appears in the overlay with
/// author, text and the Twitch look.
#[test]
#[ignore = "end-to-end: needs Edge"]
fn scenario_1_twitch_message_reaches_the_overlay() {
    let mut host = Host::start();
    host.widget("w1", widget());
    twitch_source(&mut host);
    let mut page = open_overlay(&host.overlay_url("w1"));
    twitch_say(&mut host, irc_line(1, "hello from the twitch stand-in"));
    let row = row_with(&mut page, "hello from the twitch stand-in");
    assert_eq!(row["name"], json!("Viewer_One"));
    assert_look(&row, TWITCH_LOOK);
}

/// Scenario 2: the same for a stand-in YouTube message.
#[test]
#[ignore = "end-to-end: needs Edge"]
fn scenario_2_youtube_message_reaches_the_overlay() {
    let mut host = Host::start();
    host.widget("w1", widget());
    let params = fixture_params("fixtures-youtube/youtube-api-reply.json", "youtube_source");
    host.call("youtube_source", params);
    let mut page = open_overlay(&host.overlay_url("w1"));
    host.call(
        "youtube_items",
        json!({ "answers": [{ "items": [{
            "id": "bench1",
            "snippet": {
                "type": "textMessageEvent",
                "publishedAt": "2026-01-01T10:00:00Z",
                "displayMessage": "hello from the youtube stand-in",
                "textMessageDetails": { "messageText": "hello from the youtube stand-in" }
            },
            "authorDetails": { "displayName": "Bench_Viewer", "channelId": "UCbench1" }
        }] }] }),
    );
    let row = row_with(&mut page, "hello from the youtube stand-in");
    assert_eq!(row["name"], json!("Bench_Viewer"));
    assert_look(&row, YOUTUBE_LOOK);
}

/// Scenario 3: a reply from the app window reaches the stand-in platform
/// once, from the signed-in account to its own channel.
#[test]
#[ignore = "end-to-end: needs the fixture host"]
fn scenario_3_reply_reaches_the_platform_once_with_the_account() {
    let mut host = Host::start();
    let source = twitch_source(&mut host);
    let mut window = host.window_socket();
    window
        .send_json(&json!({ "dockInput": true, "response": "reply from the bench", "tid": source }))
        .unwrap();
    wait_for("the stand-in send", WAIT, || {
        let sends = host.call("twitch_sends", json!({}));
        (!sends.as_array().unwrap().is_empty()).then_some(())
    })
    .unwrap();
    // A second send would follow within the reply path's own retry time.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        host.call("twitch_sends", json!({})),
        json!([{ "broadcaster_id": "1001", "sender_id": "1001", "message": "reply from the bench" }])
    );
}

/// The session state as the window reads it: `idle` or `running`.
fn session(host: &mut Host) -> Value {
    host.call("session_state", json!({}))
}

fn wait_session(host: &mut Host, state: &str) {
    let mut last = Value::Null;
    wait_for(&format!("session {state}"), WAIT, || {
        last = session(host);
        (last["state"] == state).then_some(())
    })
    .unwrap_or_else(|error| panic!("{error}; last: {last}"));
}

/// The OBS stand-in on a loopback port and the core configured to use it,
/// with auto start and auto stop on.
fn obs(host: &mut Host, runtime: &tokio::runtime::Runtime) -> Server {
    let server = runtime.block_on(Server::local());
    host.call("obs_configure", json!(server.config()));
    server
}

/// Scenario 4: a stream start in OBS starts the session when auto start is
/// on.
#[test]
#[ignore = "end-to-end: needs the fixture host"]
fn scenario_4_obs_stream_start_starts_the_session() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut host = Host::start();
    let source = twitch_source(&mut host);
    let server = obs(&mut host, &runtime);
    let mut socket = runtime.block_on(server.connect(false, false));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(session(&mut host)["state"], json!("idle"));
    runtime.block_on(send(&mut socket, "started"));
    wait_session(&mut host, "running");
    assert_eq!(session(&mut host)["source_ids"], json!([source]));
}

/// Scenario 5: a manual stop survives an OBS reconnect; a new stream start
/// in OBS starts the session again.
#[test]
#[ignore = "end-to-end: needs the fixture host"]
fn scenario_5_manual_stop_survives_a_reconnect_until_a_new_stream() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut host = Host::start();
    let source = twitch_source(&mut host);
    let server = obs(&mut host, &runtime);
    let socket = runtime.block_on(server.connect(false, true));
    wait_session(&mut host, "running");
    host.call("session_stop", json!({}));
    drop(socket);
    let mut socket = runtime.block_on(server.connect(false, true));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        session(&mut host)["state"],
        json!("idle"),
        "the reconnect restarted the session"
    );
    runtime.block_on(send(&mut socket, "stopped"));
    runtime.block_on(send(&mut socket, "started"));
    wait_session(&mut host, "running");
    assert_eq!(session(&mut host)["source_ids"], json!([source]));
}

/// Scenario 6: a dropped stand-in chat connection comes back and the next
/// message reaches the overlay.
#[test]
#[ignore = "end-to-end: needs Edge"]
fn scenario_6_dropped_connection_reconnects_and_the_next_message_arrives() {
    let mut host = Host::start();
    host.widget("w1", widget());
    twitch_source(&mut host);
    let mut page = open_overlay(&host.overlay_url("w1"));
    twitch_say(&mut host, irc_line(1, "before the drop"));
    row_with(&mut page, "before the drop");
    host.call("twitch_drop", json!({}));
    twitch_say(&mut host, irc_line(2, "after the reconnect"));
    let row = row_with(&mut page, "after the reconnect");
    assert_look(&row, TWITCH_LOOK);
}

/// Scenario 7: a saved widget setting reaches the open overlay page without
/// a reload.
#[test]
#[ignore = "end-to-end: needs Edge"]
fn scenario_7_live_setting_reaches_the_open_overlay() {
    let mut host = Host::start();
    let look =
        |color: &str| json!({ "chat": { "animation": "None" }, "style": { "foreground": color } });
    host.widget("w1", look("#111111"));
    let mut page = open_overlay(&host.overlay_url("w1"));
    host.call(
        "inject_capture",
        json!({ "payload": { "chatname": "Bench_Viewer", "chatmessage": "styled line", "type": "test" } }),
    );
    let row = row_with(&mut page, "styled line");
    assert_eq!(row["color"], json!("rgb(17, 17, 17)"));
    page.value("window.benchLoad = 'first load'");
    host.widget("w1", look("#222222"));
    let restyled = wait_for("restyled row", WAIT, || {
        let rows = rows(&mut page);
        (rows.len() == 1 && rows[0]["color"] == json!("rgb(34, 34, 34)")).then_some(())
    });
    assert!(restyled.is_ok(), "rows: {:?}", rows(&mut page));
    assert_eq!(
        page.value("window.benchLoad"),
        json!("first load"),
        "the page reloaded"
    );
}
