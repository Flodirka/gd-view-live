//! The Website stream scripts (`adapter-*/src/website-stream.js`) in headless
//! Edge. Each case gives the script a page address, the session values and
//! the HTML of the channel or watch page; the page's own HTML parser reads it.
//! Run: `cargo test --manifest-path rust/crates/fixture-host/Cargo.toml
//! --test website_stream -- --ignored`.

mod bench;

use serde_json::{json, Value};

const CHANNEL: &str = "UCAAAAAAAAAAAAAAAAAAAAAA";
const VIDEO: &str = "BBBBBBBBBBB";

fn script(platform: &str) -> String {
    let path = bench::repo().join(format!(
        "rust/crates/adapter-{platform}/src/website-stream.js"
    ));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Run the stream script of `platform` for `channel` with a fake location,
/// session storage and fetch that answers `html`. Returns the result and the
/// fetched addresses.
fn read(platform: &str, channel: &str, page: Value, storage: Value, html: &str) -> (Value, Value) {
    let expression = format!(
        r#"(async () => {{
            const page = {page};
            const storage = {storage};
            const location = {{ pathname: page.path, search: page.search || "" }};
            const sessionStorage = {{ getItem: key => storage[key] ?? null }};
            const calls = [];
            const fetch = async (path, options) => {{
                if (options.cache !== "no-store" || options.redirect !== "error") throw new Error("fetch options");
                calls.push(path);
                return {{ ok: true, text: async () => {html} }};
            }};
            const read = ({script});
            const data = await read({channel});
            return {{ data: JSON.parse(JSON.stringify(data)), calls }};
        }})()"#,
        html = json!(html),
        channel = json!(channel),
        script = script(platform),
    );
    let result = bench::edge::edge()
        .open("about:blank")
        .eval(&expression)
        .unwrap_or_else(|error| panic!("{platform}: {error}"));
    (result["data"].clone(), result["calls"].clone())
}

fn twitch(nodes: &str) -> Value {
    let (data, calls) = read(
        "twitch",
        "local",
        json!({ "path": "/popout/local/chat" }),
        json!({}),
        nodes,
    );
    assert_eq!(calls, json!(["/local"]));
    data
}

#[test]
#[ignore = "needs Edge"]
fn twitch_reports_only_the_exact_live_viewer_count_from_the_channel_page() {
    let title = r#"<p data-a-target="stream-title">Test stream</p>"#;
    let count = |text: &str| {
        format!(r#"{title}<span data-a-target="animated-channel-viewers-count">{text}</span>"#)
    };
    assert_eq!(
        twitch(&count("0")),
        json!({ "live": true, "title": "Test stream", "viewers": 0 })
    );
    assert_eq!(
        twitch(&count("1,987")),
        json!({ "live": true, "title": "Test stream", "viewers": 1987 })
    );
    assert_eq!(
        twitch(&count("1.9K")),
        json!({ "live": true, "title": "Test stream" })
    );
    assert_eq!(
        twitch(&format!(
            r#"{title}<div class="channel-status-info--live"></div>"#
        )),
        json!({ "live": true, "title": "Test stream" })
    );
    assert_eq!(
        twitch(&format!(
            r#"{title}<div class="channel-root__player--offline"></div>"#
        )),
        json!({ "live": false })
    );
    assert_eq!(
        twitch(&format!(
            r#"{}<a data-a-target="stream-game-link">Art</a><a data-a-target="stream-tag">Studio</a><a data-a-target="stream-tag-2">Coop</a>"#,
            count("7")
        )),
        json!({"live": true, "title": "Test stream", "viewers": 7, "category":"Art", "tags":["Studio", "Coop"]})
    );
    assert_eq!(twitch(""), json!({}));
    let (data, calls) = read(
        "twitch",
        "different",
        json!({ "path": "/popout/local/chat" }),
        json!({}),
        "",
    );
    assert_eq!((data, calls), (json!({}), json!([])));
}

/// The watch page of the stream with its player response and initial data.
fn watch(details: &Value, live: Value, count: Value) -> String {
    let player = json!({
        "videoDetails": details,
        "microformat": { "playerMicroformatRenderer": { "liveBroadcastDetails": { "isLiveNow": live } } }
    });
    let rows = json!([{ "videoPrimaryInfoRenderer": { "viewCount": { "videoViewCountRenderer": count } } }]);
    let data = json!({ "contents": { "twoColumnWatchNextResults": { "results": { "results": { "contents": rows } } } } });
    format!(
        "<script>var ytInitialPlayerResponse = {player};</script><script>var ytInitialData = {data};</script>"
    )
}

fn youtube(html: &str) -> Value {
    let (data, calls) = read(
        "youtube",
        CHANNEL,
        json!({ "path": "/live_chat", "search": format!("?v={VIDEO}") }),
        json!({ "gdvChannel": CHANNEL, "gdvVideo": VIDEO }),
        html,
    );
    assert_eq!(calls, json!([format!("/watch?v={VIDEO}")]));
    data
}

#[test]
#[ignore = "needs Edge"]
fn youtube_ties_the_watch_response_to_the_current_account_and_broadcast() {
    let details = json!({
        "videoId": VIDEO, "channelId": CHANNEL, "isLiveContent": true,
        "title": "Test stream", "viewCount": "500000"
    });
    let count = json!({ "isLive": true, "originalViewCount": "0" });
    let mut tagged = details.clone();
    tagged["keywords"] = json!(["Studio", "Coop"]);
    tagged["shortDescription"] = json!("Studio session");
    tagged["thumbnail"] = json!({ "thumbnails": [
        { "width": 120, "url": "https://example.test/small.jpg" },
        { "width": 480, "url": "https://example.test/preview.jpg" },
        { "width": 480, "url": "http://example.test/insecure.jpg" },
        { "width": 720, "url": "https://example.test/large.jpg" }
    ] });
    let page = watch(&tagged, json!(true), count.clone()).replace(
        r#""liveBroadcastDetails":"#,
        r#""category":"Gaming","liveBroadcastDetails":"#,
    );
    assert_eq!(
        youtube(&page),
        json!({
            "live": true, "title": "Test stream", "viewers": 0, "category": "Gaming",
            "tags": ["Studio", "Coop"], "description": "Studio session",
            "thumbnail": "https://example.test/preview.jpg"
        })
    );
    let live = |viewers: Value| {
        let mut row = json!({ "live": true, "title": "Test stream" });
        if !viewers.is_null() {
            row["viewers"] = viewers;
        }
        row
    };
    assert_eq!(
        youtube(&watch(&details, json!(true), count.clone())),
        live(json!(0))
    );
    assert_eq!(
        youtube(&watch(
            &details,
            json!(true),
            json!({ "isLive": true, "originalViewCount": "42" })
        )),
        live(json!(42))
    );
    assert_eq!(
        youtube(&watch(
            &details,
            json!(true),
            json!({ "isLive": false, "originalViewCount": "0" })
        )),
        live(Value::Null)
    );
    assert_eq!(
        youtube(&watch(&details, json!(true), json!({}))),
        live(Value::Null)
    );
    assert_eq!(
        youtube(&watch(&details, json!(false), count.clone())),
        json!({ "live": false })
    );
    assert_eq!(
        youtube(&watch(&details, Value::Null, count.clone())),
        json!({})
    );
    let mut other_channel = details.clone();
    other_channel["channelId"] = json!(format!("UC{}", "C".repeat(22)));
    assert_eq!(
        youtube(&watch(&other_channel, json!(true), count.clone())),
        json!({})
    );
    let mut other_video = details.clone();
    other_video["videoId"] = json!("D".repeat(11));
    assert_eq!(youtube(&watch(&other_video, json!(true), count)), json!({}));
    let (data, calls) = read(
        "youtube",
        CHANNEL,
        json!({ "path": "/live_chat", "search": format!("?v={VIDEO}") }),
        json!({}),
        "",
    );
    assert_eq!((data, calls), (json!({}), json!([])));
}
