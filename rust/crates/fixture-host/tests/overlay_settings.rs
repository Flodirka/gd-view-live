//! The overlay page (`app/overlay.html`) in headless Edge: live widget
//! settings, filters, retries and the chat renderer. Each test drives one or
//! more fresh copies of the page through `tests/bench/overlay-page.js`
//! (stand-ins for fetch, the relay socket, timers and the clock) and checks
//! what the page drew. Run: `cargo test --manifest-path
//! rust/crates/fixture-host/Cargo.toml --test overlay_settings -- --ignored`.

mod bench;

use serde_json::{json, Value};

/// Settings that the cases share.
const PRELUDE: &str = "
    const hidden = { chat: { limit: 3 }, filters: { hideBots: true } };
    const visible = { chat: { limit: 3 }, filters: { hideBots: false } };
    const invalidJson = benchInvalidJson;
";

/// Run one case's script in a new test page; returns what the script returns.
fn run(script: &str) -> Value {
    let mut page = bench::pages::open(
        "/bench-overlay-page.html",
        "typeof benchPage === 'function'",
    );
    page.value(&format!("(async () => {{ {PRELUDE} {script} }})()"))
}

#[test]
#[ignore = "needs Edge"]
fn both_views_resolve_adapter_colors_and_apply_each_wildcard_field_independently() {
    let got = run(r#"
        const p = await benchPage();
        const platforms = { twitch: { nameColor: '#123456' }, '*': { nameColor: '#abc', textColor: '#def' } };
        await p.respond({ platforms, chat: { showPlatform: false } });
        p.send({ adapter: 'twitch', type: 'youtube', chatname: 'Fixture', chatmessage: 'first' });
        p.send({ adapter: 'constructor', type: 'youtube', chatname: 'Other', chatmessage: 'second' });
        const cards = p.listNodes().map(row => [row.className, row.style.color, row.childNodes[0].style.color]);
        await p.respond({ platforms, chat: { view: 'Log', showPlatform: false }, log: { nameFormat: 'Colon', nameColon: true } }, p.refresh());
        const log = p.listNodes().map(row => [row.className, row.style.color, row.childNodes[0].textContent]);
        return { cards, log };
    "#);
    assert_eq!(
        got,
        json!({
            "cards": [
                ["gdv-line", "rgb(221, 238, 255)", "rgb(18, 52, 86)"],
                ["gdv-line", "rgb(221, 238, 255)", "rgb(170, 187, 204)"]
            ],
            "log": [
                ["gdv-log-line", "rgb(221, 238, 255)", "Fixture:"],
                ["gdv-log-line", "rgb(221, 238, 255)", "Other:"]
            ]
        })
    );
}

#[test]
#[ignore = "needs Edge"]
fn one_platform_name_and_text_colors_leave_other_platforms_on_built_in_colors() {
    let got = run(r#"
        const p = await benchPage();
        const platforms = { twitch: { nameColor: '#123456', textColor: '#654321' } };
        const colors = () => p.listNodes().map(row => {
            return [row.className, row.querySelector('.gdv-name').style.color, row.style.color];
        });
        await p.respond({ platforms, chat: { showPlatform: false } });
        p.send({ adapter: 'twitch', type: 'twitch', chatname: 'First', chatmessage: 'own colors' });
        p.send({ adapter: 'youtube', type: 'youtube', chatname: 'Second', chatmessage: 'built-in' });
        const cards = colors();
        await p.respond({ platforms, chat: { view: 'Log', showPlatform: false } }, p.refresh());
        return { cards, log: colors() };
    "#);
    // An empty row color keeps the style text color of the list.
    let rows = |class: &str| {
        json!([
            [class, "rgb(18, 52, 86)", "rgb(101, 67, 33)"],
            [class, "rgb(255, 68, 68)", ""]
        ])
    };
    assert_eq!(
        got,
        json!({"cards": rows("gdv-line"), "log": rows("gdv-log-line")})
    );
}

#[test]
#[ignore = "needs Edge"]
fn legacy_settings_migrate_platform_filters_and_image_tags_to_adapter_ids() {
    let got = run(r#"
        const p = await benchPage();
        const media = { id: 'asset_' + '1'.repeat(32) };
        await p.respond({
            chat: { source: 'YouTube' },
            images: { boxRule: 'By platform', boxes: [{ platform: 'YouTube', media }] }
        });
        p.send({ type: 'youtubeshorts', chatname: 'First', chatmessage: 'legacy' });
        p.send({ type: 'youtube', adapter: 'twitch', chatname: 'Second', chatmessage: 'blocked' });
        const legacy = { rows: p.rows(), image: p.listNodes()[0].style.backgroundImage };
        await p.respond({ chat: { source: 'youtube', view: 'Log' }, images: {
            boxRule: 'By platform', boxes: [{ platform: 'youtube', media }]
        } }, p.refresh());
        return { legacy, log: { rows: p.rows(), image: p.listNodes()[0].style.backgroundImage } };
    "#);
    assert_eq!(got["legacy"]["rows"], json!(["legacy"]));
    let image = got["legacy"]["image"].as_str().unwrap();
    assert!(
        image.contains(&format!("asset_{}", "1".repeat(32))),
        "{image}"
    );
    assert_eq!(got["log"], json!({ "rows": ["legacy"], "image": "" }));
}

#[test]
#[ignore = "needs Edge"]
fn badges_draw_before_the_name_in_both_views_and_unsafe_or_disabled_badges_do_not() {
    let got = run(r#"
        const p = await benchPage();
        const png = 'data:image/png;base64,iVBORw0KGgo=';
        const chatbadges = [{ type: 'img', src: png }, { type: 'text', text: 'mod' }, { type: 'img', src: 'javascript:x' }, png];
        const badges = () => p.listNodes().map(row => [...row.childNodes]
            .filter(node => node.className === 'gdv-badge')
            .map(node => node.tagName === 'IMG' ? node.getAttribute('src') : node.textContent));
        const beforeName = () => p.listNodes().map(row => {
            const nodes = [...row.childNodes];
            return nodes.findIndex(node => node.className === 'gdv-badge') < nodes.findIndex(node => node.className === 'gdv-name');
        });
        await p.respond({});
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'cards', chatbadges });
        const cards = { badges: badges(), before: beforeName() };
        await p.respond({ chat: { view: 'Log' } }, p.refresh());
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'log', chatbadges });
        const log = { badges: badges(), before: beforeName() };
        await p.respond({ chat: { showBadges: false } }, p.refresh());
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'off', chatbadges });
        return { cards, log, off: badges().slice(-1) };
    "#);
    let png = "data:image/png;base64,iVBORw0KGgo=";
    assert_eq!(
        got["cards"],
        json!({ "badges": [[png, "mod", png]], "before": [true] })
    );
    assert_eq!(got["log"]["badges"][1], json!([png, "mod", png]));
    assert_eq!(got["log"]["before"][1], json!(true));
    assert_eq!(got["off"], json!([[]]));
}

#[test]
#[ignore = "needs Edge"]
fn canvas_padding_sets_the_top_and_bottom_inset_in_both_views_side_padding_sets_the_sides() {
    let got = run(r#"
        const p = await benchPage();
        const viewport = () => p.appearance().css.match(/\.gdv-viewport\{[^}]*padding:([^;}]*)/)[1];
        const insets = [];
        for (const [view, padding] of [['Cards', 3], ['Cards', 4], ['Cards', 5], ['Log', 4]]) {
            await p.respond({ chat: { view }, canvas: { padding }, typography: { sidePadding: 6 } }, insets.length ? p.refresh() : undefined);
            insets.push(viewport());
        }
        return insets;
    "#);
    assert_eq!(got, json!(["3px 6px", "4px 6px", "5px 6px", "4px 6px"]));
}

#[test]
#[ignore = "needs Edge"]
fn the_sliced_canvas_and_frame_sit_outside_the_scrolling_viewport_and_clear_on_refresh() {
    let got = run(r#"
        const p = await benchPage();
        const media = { id: 'asset_' + '2'.repeat(32) };
        await p.respond({ canvas: { bgImage: media, bgFit: 'Slice', bgSlice: '5 8', frameImage: media, frameRepeat: 'Repeat' } });
        const frame = p.frame();
        const [bg, viewport] = frame.childNodes;
        const sliced = { classes: [bg.className, viewport.className], bg: bg.style.borderImage, frame: frame.style.borderImage };
        await p.respond({}, p.refresh());
        return { sliced, cleared: { frame: frame.style.borderImage, classes: [...frame.childNodes].map(node => node.className) } };
    "#);
    assert_eq!(got["sliced"]["classes"], json!(["gdv-bg", "gdv-viewport"]));
    // Edge writes the shorthand in its shortest form: `5 8 5 8 fill stretch`
    // reads back as `5 8 fill / 1 / 0 stretch`.
    let bg = got["sliced"]["bg"].as_str().unwrap();
    assert!(
        bg.contains(") 5 8 fill /") && bg.ends_with(" stretch"),
        "{bg}"
    );
    let frame = got["sliced"]["frame"].as_str().unwrap();
    assert!(
        frame.contains(") 16 /") && frame.ends_with(" round"),
        "{frame}"
    );
    assert_eq!(
        got["cleared"],
        json!({ "frame": "", "classes": ["gdv-viewport"] })
    );
}

#[test]
#[ignore = "needs Edge"]
fn initial_settings_and_a_style_refresh_preserve_allowed_chat_in_order() {
    let got = run(r#"
        const p = await benchPage();
        p.message(true, 'early bot');
        p.message(false, 'first');
        const early = p.counts.appended;
        await p.respond(hidden);
        const initial = p.rows();
        const update = p.refresh();
        p.message(false, 'second');
        await p.respond({ ...hidden, style: { foreground: '#123456' } }, update);
        return [early, initial, p.rows()];
    "#);
    assert_eq!(got, json!([0, ["first"], ["first", "second"]]));
}

#[test]
#[ignore = "needs Edge"]
fn lifting_a_filter_never_restores_removed_or_previously_blocked_messages() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(visible);
        p.message(true, 'formerly visible');
        const shown = p.rows();
        const tighten = p.refresh();
        p.message(true, 'before tightening');
        const tightening = p.counts.appended;
        await p.respond(hidden, tighten);
        const tightened = p.rows();
        const loosen = p.refresh();
        p.message(true, 'before lifting');
        const lifting = p.counts.appended;
        p.message(false, 'allowed');
        await p.respond(visible, loosen);
        const lifted = p.rows();
        p.message(true, 'new bot');
        return [shown, tightening, tightened, lifting, lifted, p.rows()];
    "#);
    assert_eq!(
        got,
        json!([
            ["formerly visible"],
            1,
            [],
            1,
            ["allowed"],
            ["allowed", "new bot"]
        ])
    );
}

#[test]
#[ignore = "needs Edge"]
fn filter_lists_trim_and_lowercase_entries_and_ignore_empty_strings() {
    let got = run(r#"
        const p = await benchPage();
        const filters = { muted: ['  MuTedViewer  '], words: ['  BlOCked  '] };
        await p.respond({ filters });
        p.message(false, 'muted author', 'mUTEDviewer');
        p.message(false, 'message with BLOCKED text');
        p.message(false, 'allowed');
        const initial = p.rows();
        await p.respond({ filters: { muted: [...filters.muted, ''], words: [...filters.words, '', '  '] } }, p.refresh());
        p.message(false, 'also allowed', '');
        return [initial, p.rows()];
    "#);
    assert_eq!(got, json!([["allowed"], ["allowed", "also allowed"]]));
}

#[test]
#[ignore = "needs Edge"]
fn a_missing_or_invalid_widget_clears_chat_and_recovers_without_replay() {
    let got = run(r#"
        const out = [];
        for (const invalid of [null, invalidJson, { filters: { hideBots: 'true' } }, { filters: { muted: [1] } }, { chat: { source: 42 } }, { style: 'x' }, { chat: [] }]) {
            const p = await benchPage();
            await p.respond(hidden);
            p.message(false, 'old');
            p.message(true, 'hidden');
            const before = p.rows();
            const update = p.refresh();
            p.message(false, 'pending');
            await p.respond(invalid, update);
            p.message(true, 'during failure');
            const failed = p.rows();
            await p.respond(visible, p.refresh());
            p.message(false, 'recovered');
            out.push([before, failed, p.rows()]);
        }
        return out;
    "#);
    let case = json!([["old"], [], ["recovered"]]);
    assert_eq!(got, Value::Array(vec![case; 7]));
}

#[test]
#[ignore = "needs Edge"]
fn an_invalid_widget_id_cannot_fall_back_to_an_unscoped_overlay() {
    let got = run(r#"
        const out = [];
        for (const query of ['&widget=', '&widget=bad%2Fid', '']) {
            const p = await benchPage('?session=fixture' + query);
            p.message(true);
            out.push(p.counts.appended);
        }
        return out;
    "#);
    assert_eq!(got, json!([0, 0, 1]));
}

#[test]
#[ignore = "needs Edge"]
fn a_late_response_cannot_replace_newer_widget_settings() {
    let got = run(r#"
        const p = await benchPage();
        const stale = p.refresh();
        await p.respond(hidden, p.refresh());
        await p.respond(visible, stale);
        p.message(true);
        const bot = p.counts.appended;
        p.message(false);
        return [bot, p.counts.appended];
    "#);
    assert_eq!(got, json!([0, 1]));
}

#[test]
#[ignore = "needs Edge"]
fn a_later_refresh_drops_messages_queued_before_its_notification() {
    let got = run(r#"
        const out = [];
        for (const intermediate of [hidden, null]) {
            const p = await benchPage();
            await p.respond(visible);
            const first = p.refresh();
            p.message(true, 'between notifications');
            const second = p.refresh();
            p.message(false, 'after second notification');
            await p.respond(intermediate, first);
            await p.respond(visible, second);
            out.push(p.rows());
        }
        return out;
    "#);
    assert_eq!(
        got,
        json!([["after second notification"], ["after second notification"]])
    );
}

#[test]
#[ignore = "needs Edge"]
fn deleting_a_widget_clears_its_background_and_custom_css() {
    let got = run(r#"
        const p = await benchPage();
        const color = '#123456';
        const customCss = '.gdv-chat{outline:2px solid red}';
        await p.respond({ canvas: {
            canvasColor: color, bgOpacity: 100,
            bgImage: { id: 'asset_0123456789abcdef0123456789abcdef' }
        }, customCss });
        const appearance = () => {
            const { background, css } = p.appearance();
            return { background, color: css.includes(color), customCss: css.includes(customCss) };
        };
        const saved = appearance();
        await p.respond(null, p.refresh());
        return [saved, appearance()];
    "#);
    assert_eq!(
        got,
        json!([
            { "background": true, "color": true, "customCss": true },
            { "background": false, "color": false, "customCss": false }
        ])
    );
}

#[test]
#[ignore = "needs Edge"]
fn restyling_and_changing_filters_respect_the_chat_limit() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(hidden);
        for (let i = 0; i < 1000; i++) p.message(true);
        const hiddenRows = p.counts.appended;
        const before = p.counts.draws;
        await p.respond({ ...hidden, style: { foreground: '#123456' } }, p.refresh());
        const redrawn = p.counts.draws - before;
        await p.respond(visible, p.refresh());
        const appended = p.counts.appended;
        p.message(true);
        return { hiddenRows, redrawn, appended, next: p.counts.appended };
    "#);
    assert_eq!(got["hiddenRows"], json!(0));
    let (redrawn, appended) = (
        got["redrawn"].as_u64().unwrap(),
        got["appended"].as_u64().unwrap(),
    );
    assert!(
        redrawn <= 3 && appended <= 3,
        "limit=3 redrawn={redrawn} appended={appended}"
    );
    assert_eq!(got["next"], json!(appended + 1));
}

#[test]
#[ignore = "needs Edge"]
fn overlay_html_connects_to_the_relay_port_named_in_localserverport() {
    let got = run(r#"
        const p = await benchPage('?widget=w1&session=fixture&localserver&localserverport=4321');
        return p.socketUrl();
    "#);
    assert_eq!(got, json!("ws://127.0.0.1:4321"));
}

#[test]
#[ignore = "needs Edge"]
fn a_whole_overlay_widgets_write_refreshes_the_page_and_another_widget_does_not() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(visible);
        p.message(true, 'shown');
        const shown = p.rows();
        const other = p.refresh('w2');
        await p.respond(hidden, other);
        const afterOther = p.rows();
        const whole = p.refresh(null);
        const fetched = whole !== other;
        await p.respond(hidden, whole);
        return [shown, afterOther, fetched, p.rows()];
    "#);
    assert_eq!(got, json!([["shown"], ["shown"], true, []]));
}

#[test]
#[ignore = "needs Edge"]
fn a_reconnect_fetches_the_settings_again_including_a_change_made_while_the_relay_was_down() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(visible);
        p.message(true, 'before outage');
        p.disconnect();
        // The change has no frame: the relay was down when it was saved.
        const before = p.requests.length;
        p.runTimers();
        const url = p.socketUrl();
        p.reconnect();
        const fetched = p.requests.length - before;
        await p.respond(hidden);
        p.message(true, 'bot after reconnect');
        p.message(false, 'viewer after reconnect');
        return { url, fetched, rows: p.rows() };
    "#);
    assert!(
        got["url"].as_str().unwrap().starts_with("ws://127.0.0.1:"),
        "{got}"
    );
    assert_eq!(got["fetched"], json!(1));
    assert_eq!(got["rows"], json!(["viewer after reconnect"]));
}

#[test]
#[ignore = "needs Edge"]
fn a_failed_settings_fetch_retries_with_backoff_and_recovers() {
    let got = run(r#"
        const out = [];
        for (const kind of ['network', 500, 404]) {
            const p = await benchPage();
            await p.fail(kind);
            p.message(false, 'during failure');
            const during = p.rows();
            const delays = [], fetched = [];
            for (let i = 0; i < 8; i++) {
                const before = p.requests.length;
                p.runTimers(timer => { delays.push(timer.ms); return true; });
                fetched.push(p.requests.length - before);
                if (i < 7) await p.fail(kind);
            }
            await p.respond(visible);
            p.message(false, 'recovered');
            out.push({ during, delays, fetched, rows: p.rows() });
        }
        return out;
    "#);
    let case = json!({
        "during": [],
        "delays": [250, 500, 1000, 2000, 4000, 8000, 10000, 10000],
        "fetched": [1, 1, 1, 1, 1, 1, 1, 1],
        "rows": ["recovered"]
    });
    assert_eq!(got, Value::Array(vec![case; 3]));
}

#[test]
#[ignore = "needs Edge"]
fn a_newer_refresh_stops_the_retry_of_an_older_one() {
    let got = run(r#"
        const p = await benchPage();
        await p.fail('network');
        const update = p.refresh();
        const count = p.requests.length;
        p.runTimers();
        const retried = p.requests.length - count;
        await p.respond(visible, update);
        p.message(false, 'shown');
        return [retried, p.rows()];
    "#);
    assert_eq!(got, json!([0, ["shown"]]));
}

#[test]
#[ignore = "needs Edge"]
fn after_a_core_restart_the_page_shows_the_saved_look_once_the_overlay_server_answers() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(visible);
        p.disconnect();
        p.runTimers();
        // The relay is back before the overlay server: the first fetch fails.
        p.reconnect();
        await p.fail('network');
        const failed = p.rows();
        p.runTimers();
        await p.respond({ ...hidden, style: { foreground: '#654321' } });
        const look = p.appearance().css.includes('#654321');
        p.message(true, 'bot');
        p.message(false, 'viewer');
        return [failed, look, p.rows()];
    "#);
    assert_eq!(got, json!([[], true, ["viewer"]]));
}

#[test]
#[ignore = "needs Edge"]
fn a_layout_without_chat_code_gets_live_settings_and_its_first_messages() {
    let got = run(r#"
        const seen = { visuals: [], added: [] };
        const p = await benchPage('?widget=w1&session=fixture&layout=probe', win => {
            win.GDVRender.layout('probe', { create() {
                return {
                    add(payload) { seen.added.push(payload.value); },
                    setVisual(visual) { seen.visuals.push(visual.style && visual.style.foreground); },
                    accepts() { return true; },
                    clear() {}
                };
            } });
        });
        // No chat fields: the shared page must still keep it until the settings arrive.
        p.send({ value: 'first' });
        const early = [...seen.added];
        await p.respond({ style: { foreground: '#111111' } });
        const loaded = [...seen.added];
        await p.respond({ style: { foreground: '#222222' } }, p.refresh());
        p.send({ value: 'second' });
        return [early, loaded, seen.visuals.at(-1), seen.added];
    "#);
    assert_eq!(got, json!([[], ["first"], "#222222", ["first", "second"]]));
}

#[test]
#[ignore = "needs Edge"]
fn a_settings_refresh_keeps_each_rows_remaining_show_time_and_does_not_replay_its_entry() {
    let got = run(r#"
        const p = await benchPage();
        const timed = { chat: { limit: 3, showtime: 5000, animation: 'Fade' }, filters: { hideBots: false } };
        await p.respond(timed);
        p.message(false, 'first');
        const entry = p.listNodes()[0].classList.contains('gdv-anim');
        p.clock.now += 3000;
        await p.respond({ ...timed, style: { foreground: '#123456' } }, p.refresh());
        const rows = p.rows();
        const replayed = p.listNodes()[0].classList.contains('gdv-anim');
        const remaining = p.timers().map(timer => timer.ms).filter(ms => ms > 1000);
        // A row whose time ran out during the refresh is not shown again.
        p.clock.now += 2500;
        await p.respond({ ...timed, style: { foreground: '#654321' } }, p.refresh());
        return { entry, rows, replayed, remaining, expired: p.rows() };
    "#);
    assert_eq!(
        got,
        json!({ "entry": true, "rows": ["first"], "replayed": false, "remaining": [2000], "expired": [] })
    );
}

#[test]
#[ignore = "needs Edge"]
fn a_widget_id_outside_the_allowed_pattern_sends_no_settings_request() {
    let got = run(r#"
        const out = [];
        for (const query of ['&widget=bad%2Fid', '&widget=' + 'a'.repeat(65), '&widget=a.b']) {
            out.push((await benchPage('?session=fixture' + query)).requests.length);
        }
        const allowed = (await benchPage('?session=fixture&widget=' + 'a'.repeat(64))).requests.length;
        return [out, allowed];
    "#);
    assert_eq!(got, json!([[0, 0, 0], 2]));
}
