//! The overlay page (`app/overlay.html`) in headless Edge: live widget
//! settings, retries and the chat renderer. The page has no message filters:
//! the hub applies the Stream filters before the relay (`gdv_core::hub`,
//! `gdv_core::stream_filters`, tested there). Each test drives one or
//! more fresh copies of the page through `tests/bench/overlay-page.js`
//! (stand-ins for fetch, the relay socket, timers and the clock) and checks
//! what the page drew. Run: `cargo test --manifest-path
//! rust/crates/fixture-host/Cargo.toml --test overlay_settings -- --ignored`.

mod bench;

use serde_json::{json, Value};

/// Settings that the cases share.
const PRELUDE: &str = "
    const look = foreground => ({ chat: { limit: 3 }, style: { foreground } });
    const first = look('#111111'), second = look('#222222');
    // The look the page draws now: 'first', 'second' or none of them.
    const drawn = p => ['first', 'second'].filter((_, i) => p.appearance().css.includes([first, second][i].style.foreground)).join();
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
fn preview_samples_show_what_the_element_controls_change() {
    let mut page = bench::pages::open(
        "/preview.html?width=500&height=720&adapter=twitch&adapter=youtube&sample=A&sample=B&sample=C&sample=LongTextForWrappingAcrossSeveralLinesInANarrowWidget&sample=E",
        "document.querySelector('iframe').contentDocument.querySelectorAll('.gdv-list > *').length === 5",
    );
    let got = page.value(r#"(async () => {
        const frame = document.querySelector('iframe').contentWindow;
        const list = frame.document.querySelector('.gdv-list');
        const count = part => list.querySelectorAll('[data-part="' + part + '"]').length;
        const counts = () => ['badges', 'portrait', 'icon', 'name', 'time'].map(count);
        const update = send => new Promise(resolve => {
            frame.addEventListener('message', () => resolve(), {once:true});
            send();
        });
        await update(() => gdvTry({chat:{showBadges:false, showPlatform:false, showAuthor:false},
            images:{portraitRule:'Off'}, parts:{showTime:false}}));
        const hidden = counts();
        await update(() => gdvTry({chat:{showBadges:true, showPlatform:true, showAuthor:true},
            images:{layout:'Stacked', portraitRule:'Avatar', portraitSize:36}, parts:{showTime:true, badgesAlign:'Right'}}));
        const visible = counts();
        const textBadge = list.querySelector('span.gdv-badge')?.textContent;
        const right = list.querySelectorAll('.gdv-right .gdv-badges').length;
        const images = [...list.querySelectorAll('img')];
        await Promise.all(images.map(img => img.decode()));
        const loaded = images.every(img => img.naturalWidth && img.clientWidth);
        const size = list.querySelector('.gdv-portrait').clientWidth;
        const last = list.lastElementChild.querySelectorAll('img.gdv-badge').length;
        const emoji = list.lastElementChild.textContent.includes('🚀');
        await update(() => gdvTry({images:{layout:'Dialog'}, parts:{badgesAlign:'Center', badgesLine:'Own line'}}));
        const center = list.querySelectorAll('.gdv-center .gdv-badges').length;
        await update(() => gdvTry({chat:{view:'Log'}, parts:{badgesAlign:'Right'}}));
        const log = list.querySelectorAll('.gdv-log-line .gdv-right .gdv-badges').length;
        await update(() => gdvTry({chat:{limit:1}}));
        const one = list.querySelectorAll('.gdv-list > :not(.gdv-out) .gdv-badge').length;
        await update(() => gdvTry({chat:{limit:5}}));
        const restored = list.childElementCount;
        await update(() => gdvTry({chat:{showtime:10}}));
        const deadline = performance.now() + 3000;
        while (list.childElementCount && performance.now() < deadline)
            await new Promise(resolve => setTimeout(resolve, 50));
        if (list.childElementCount) throw Error('Preview did not clear expired samples');
        await update(() => gdvTry({chat:{showtime:0}}));
        const afterTimer = list.childElementCount;
        await update(() => gdvTestMessage({chatname:'Test', chatmessage:'Sample'}));
        const test = !!list.lastElementChild.querySelector('.gdv-badge');
        return {hidden, visible, textBadge, right, loaded, size, last, emoji, center, log, one, restored, afterTimer, test};
    })()"#);
    assert_eq!(
        got,
        json!({"hidden":[0,0,0,0,0], "visible":[3,5,5,5,5], "textBadge":"🛡️", "right":3, "loaded":true,
            "size":36, "last":2, "emoji":true, "center":3, "log":3, "one":2,
            "restored":5, "afterTimer":5, "test":true})
    );
}

#[test]
#[ignore = "needs Edge"]
fn live_preview_does_not_inject_examples_or_replay_trimmed_messages() {
    let mut page = bench::pages::open(
        "/preview.html?live=1&sample=Example",
        "document.readyState === 'complete' && !!document.querySelector('iframe').contentDocument.querySelector('.gdv-list')",
    );
    let got = page.value(
        r#"(async () => {
        const frame = document.querySelector('iframe').contentWindow;
        const list = frame.document.querySelector('.gdv-list');
        const send = data => new Promise(resolve => {
            frame.addEventListener('message', () => resolve(), {once:true});
            frame.postMessage(data, location.origin);
        });
        await send({gdvTry:{chat:{limit:1}}});
        const initial = list.childElementCount;
        for (const chatmessage of ['first', 'second'])
            await send({gdvPreview:{chatname:'Guest', chatmessage}});
        await send({gdvTry:{chat:{limit:5}}});
        return [initial, list.childElementCount, list.querySelector('.gdv-text').textContent,
            list.querySelectorAll('.gdv-badge').length];
    })()"#,
    );
    assert_eq!(got, json!([0, 1, "second", 0]));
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
        const cards = p.listNodes().map(row => [row.className, row.style.color, row.querySelector('.gdv-name').style.color]);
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
fn legacy_image_tags_migrate_to_adapter_ids() {
    let got = run(r#"
        const p = await benchPage();
        const media = { id: 'asset_' + '1'.repeat(32) };
        const images = () => p.listNodes().map(row => row.style.backgroundImage.includes(media.id));
        const out = [];
        for (const platform of ['YouTube', 'youtube']) {
            await p.respond({ images: { boxRule: 'By platform', boxes: [{ platform, media }] } }, out.length ? p.refresh() : undefined);
            if (!out.length) {
                p.send({ type: 'youtubeshorts', chatname: 'First', chatmessage: 'own image' });
                p.send({ type: 'youtube', adapter: 'twitch', chatname: 'Second', chatmessage: 'no image' });
            }
            out.push({ rows: p.rows(), images: images() });
        }
        await p.respond({ chat: { view: 'Log' }, images: { boxRule: 'By platform', boxes: [{ platform: 'youtube', media }] } }, p.refresh());
        return { cards: out, log: images() };
    "#);
    let cards = json!({ "rows": ["own image", "no image"], "images": [true, false] });
    assert_eq!(
        got,
        json!({ "cards": [cards, cards], "log": [false, false] })
    );
}

#[test]
#[ignore = "needs Edge"]
fn badges_draw_before_the_name_in_both_views_and_unsafe_or_disabled_badges_do_not() {
    let got = run(r#"
        const p = await benchPage();
        const png = 'data:image/png;base64,iVBORw0KGgo=';
        const chatbadges = [{ type: 'img', src: png }, { type: 'text', text: 'mod' }, { type: 'img', src: 'javascript:x' }, png];
        const badges = () => p.listNodes().map(row => [...row.querySelectorAll('.gdv-badge')]
            .map(node => node.tagName === 'IMG' ? node.getAttribute('src') : node.textContent));
        const parts = () => p.listNodes().map(row => [...row.querySelectorAll('[data-part]')].map(node => node.dataset.part));
        await p.respond({});
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'cards', chatbadges });
        const cards = { badges: badges(), parts: parts() };
        await p.respond({ chat: { view: 'Log' } }, p.refresh());
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'log', chatbadges });
        const log = { badges: badges(), parts: parts() };
        await p.respond({ chat: { showBadges: false } }, p.refresh());
        p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'off', chatbadges });
        return { cards, log, off: { badges: badges().at(-1), parts: parts().at(-1) } };
    "#);
    let png = "data:image/png;base64,iVBORw0KGgo=";
    assert_eq!(
        got["cards"],
        json!({ "badges": [[png, "mod", png]], "parts": [["icon", "badges", "name", "text"]] })
    );
    assert_eq!(got["log"]["badges"][1], json!([png, "mod", png]));
    assert_eq!(
        got["log"]["parts"][1],
        json!(["icon", "badges", "name", "text"])
    );
    assert_eq!(
        got["off"],
        json!({ "badges": [], "parts": ["icon", "name", "text"] })
    );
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
fn initial_settings_and_a_style_refresh_preserve_chat_in_order() {
    let got = run(r#"
        const p = await benchPage();
        p.send({ value: 'not a chat message' });
        p.message(false, 'first');
        const early = p.counts.appended;
        await p.respond(first);
        const initial = p.rows();
        const update = p.refresh();
        p.message(true, 'second');
        const waiting = p.rows();
        await p.respond(second, update);
        return [early, initial, waiting, p.rows(), drawn(p)];
    "#);
    assert_eq!(
        got,
        json!([0, ["first"], ["first"], ["first", "second"], "second"])
    );
}

#[test]
#[ignore = "needs Edge"]
fn message_filters_in_widget_settings_hide_nothing() {
    let got = run(r#"
        const out = [];
        // The last two hold values that the removed filters never had.
        for (const chat of [{ source: 'youtube', content: 'Alerts only' }, { content: 'Unknown' }, { source: 5 }]) {
            const p = await benchPage();
            await p.respond({
                chat,
                filters: { hideBots: true, hideCommands: true, muted: ['muted'], words: ['blocked'], minLength: 50 }
            });
            p.message(true, 'bot');
            p.message(false, '!command');
            p.message(false, 'by a muted author', 'Muted');
            p.message(false, 'blocked word');
            p.send({ type: 'twitch', chatname: 'Fixture', chatmessage: 'other platform' });
            p.send({ type: 'youtube', chatname: 'Fixture', chatmessage: 'alert', event: 'follow' });
            out.push(p.rows());
        }
        return out;
    "#);
    let rows = json!([
        "bot",
        "!command",
        "by a muted author",
        "blocked word",
        "other platform",
        "alert"
    ]);
    assert_eq!(got, Value::Array(vec![rows; 3]));
}

#[test]
#[ignore = "needs Edge"]
fn a_missing_or_invalid_widget_clears_chat_and_recovers_without_replay() {
    let got = run(r#"
        const out = [];
        for (const invalid of [null, invalidJson, { style: 'x' }, { chat: [] }]) {
            const p = await benchPage();
            await p.respond(first);
            p.message(false, 'old');
            const before = p.rows();
            const update = p.refresh();
            p.message(false, 'pending');
            await p.respond(invalid, update);
            p.message(false, 'during failure');
            const failed = p.rows();
            await p.respond(second, p.refresh());
            p.message(false, 'recovered');
            out.push([before, failed, p.rows()]);
        }
        return out;
    "#);
    let case = json!([["old"], [], ["recovered"]]);
    assert_eq!(got, Value::Array(vec![case; 4]));
}

#[test]
#[ignore = "needs Edge"]
fn an_invalid_widget_id_cannot_fall_back_to_an_unscoped_overlay() {
    let got = run(r#"
        const out = [];
        for (const query of ['&widget=', '&widget=bad%2Fid', '']) {
            const p = await benchPage('?session=fixture&localserverport=17833' + query);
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
        await p.respond(second, p.refresh());
        const newer = drawn(p);
        await p.respond(first, stale);
        p.message(false);
        return [newer, drawn(p), p.counts.appended];
    "#);
    assert_eq!(got, json!(["second", "second", 1]));
}

#[test]
#[ignore = "needs Edge"]
fn a_later_refresh_keeps_messages_queued_before_its_notification() {
    let got = run(r#"
        const out = [];
        for (const intermediate of [second, null]) {
            const p = await benchPage();
            await p.respond(first);
            const earlier = p.refresh();
            p.message(false, 'between notifications');
            const later = p.refresh();
            p.message(false, 'after second notification');
            await p.respond(intermediate, earlier);
            await p.respond(first, later);
            out.push(p.rows());
        }
        return out;
    "#);
    let case = json!(["between notifications", "after second notification"]);
    assert_eq!(got, Value::Array(vec![case; 2]));
}

#[test]
#[ignore = "needs Edge"]
fn messages_queued_over_two_refreshes_stay_within_the_pending_limit() {
    let got = run(r#"
        const added = [];
        const p = await benchPage('?widget=w1&session=fixture&localserverport=17833&layout=probe', win => {
            win.GDVRender.layout('probe', { pendingLimit: 3, create() {
                return {
                    add(payload) { added.push(payload.value); },
                    setVisual() {},
                    accepts() { return true; },
                    clear() {}
                };
            } });
        });
        await p.respond(first);
        p.refresh();
        p.send({ value: 1 });
        p.send({ value: 2 });
        const later = p.refresh();
        p.send({ value: 3 });
        p.send({ value: 4 });
        await p.respond(second, later);
        return added;
    "#);
    assert_eq!(got, json!([2, 3, 4]));
}

#[test]
#[ignore = "needs Edge"]
fn a_widget_missing_or_invalid_after_two_refreshes_clears_chat_without_replay() {
    let got = run(r#"
        const out = [];
        for (const invalid of [null, invalidJson, { style: 'x' }]) {
            const p = await benchPage();
            await p.respond(first);
            p.message(false, 'old');
            p.refresh();
            p.message(false, 'between notifications');
            const later = p.refresh();
            p.message(false, 'after second notification');
            await p.respond(invalid, later);
            const failed = p.rows();
            await p.respond(second, p.refresh());
            p.message(false, 'recovered');
            out.push([failed, p.rows()]);
        }
        return out;
    "#);
    assert_eq!(got, Value::Array(vec![json!([[], ["recovered"]]); 3]));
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
fn restyling_and_changing_the_limit_respect_the_chat_limit() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(first);
        for (let i = 0; i < 1000; i++) p.message(false, 'message ' + i);
        // The rows over the limit leave after their exit animation.
        p.runTimers();
        const rows = p.rows();
        const before = p.counts.draws;
        await p.respond(second, p.refresh());
        const redrawn = p.counts.draws - before;
        await p.respond({ chat: { limit: 2 } }, p.refresh());
        p.runTimers();
        return { rows, redrawn, lowered: p.rows() };
    "#);
    assert_eq!(
        got,
        json!({
            "rows": ["message 997", "message 998", "message 999"],
            "redrawn": 3,
            "lowered": ["message 998", "message 999"]
        })
    );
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
        await p.respond(first);
        p.message(false, 'shown');
        const count = p.requests.length;
        p.refresh('w2');
        const other = p.requests.length - count;
        const whole = p.refresh(null);
        const fetched = p.requests.length - count;
        await p.respond(second, whole);
        return [other, fetched, drawn(p), p.rows()];
    "#);
    assert_eq!(got, json!([0, 1, "second", ["shown"]]));
}

#[test]
#[ignore = "needs Edge"]
fn a_reconnect_fetches_the_settings_again_including_a_change_made_while_the_relay_was_down() {
    let got = run(r#"
        const p = await benchPage();
        await p.respond(first);
        p.message(false, 'before outage');
        p.disconnect();
        // The change has no frame: the relay was down when it was saved.
        const before = p.requests.length;
        p.runTimers();
        const url = p.socketUrl();
        p.reconnect();
        const fetched = p.requests.length - before;
        await p.respond(second);
        p.message(false, 'after reconnect');
        return { url, fetched, look: drawn(p), rows: p.rows() };
    "#);
    assert!(
        got["url"].as_str().unwrap().starts_with("ws://127.0.0.1:"),
        "{got}"
    );
    assert_eq!(got["fetched"], json!(1));
    assert_eq!(got["look"], json!("second"));
    assert_eq!(got["rows"], json!(["before outage", "after reconnect"]));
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
            await p.respond(first);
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
        await p.respond(first, update);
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
        await p.respond(first);
        p.message(false, 'before restart');
        p.disconnect();
        p.runTimers();
        // The relay is back before the overlay server: the first fetch fails.
        p.reconnect();
        await p.fail('network');
        const failed = p.rows();
        p.runTimers();
        await p.respond(second);
        p.message(false, 'after restart');
        return [failed, drawn(p), p.rows()];
    "#);
    assert_eq!(got, json!([[], "second", ["after restart"]]));
}

#[test]
#[ignore = "needs Edge"]
fn a_layout_without_chat_code_gets_live_settings_and_its_first_messages() {
    let got = run(r#"
        const seen = { visuals: [], added: [] };
        const p = await benchPage('?widget=w1&session=fixture&localserverport=17833&layout=probe', win => {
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
        const timed = { chat: { limit: 3, showtime: 5000, animation: 'Fade' } };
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
            out.push((await benchPage('?session=fixture&localserverport=17833' + query)).requests.length);
        }
        const allowed = (await benchPage('?session=fixture&localserverport=17833&widget=' + 'a'.repeat(64))).requests.length;
        return [out, allowed];
    "#);
    assert_eq!(got, json!([[0, 0, 0], 2]));
}
