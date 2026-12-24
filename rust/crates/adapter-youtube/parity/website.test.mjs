import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const script = readFileSync(new URL("../src/website.js", import.meta.url), "utf8");
const own = "UC" + "A".repeat(22);
const other = "UC" + "B".repeat(22);

async function account({ id, signedIn = true, links = [] }) {
    const events = [];
    let poll;
    const context = {
        window: { ytcfg: { get: key => key === "LOGGED_IN" ? signedIn : id } },
        document: { readyState: "complete", querySelector: () => null },
        location: { pathname: "/account", search: "", replace: path => events.push(path) },
        sessionStorage: { getItem() {}, removeItem() {}, setItem() {} },
        whenAvailable: find => { poll = find; },
        report: (event, data) => events.push(event === "progress" ? data.step : event),
        URLSearchParams,
        fetch: async path => {
            events.push(path);
            return { ok: true, text: async () => JSON.stringify(links.map(channel => ({url: "/channel/" + channel}))) };
        },
    };
    vm.runInNewContext(script, context);
    for (let i = 0; i < 3; i++) {
        if (poll()) break;
        await new Promise(resolve => setImmediate(resolve));
    }
    return events;
}

test("use the current account without another request when its channel is present", async () => {
    assert.deepEqual(await account({ id: own }), ["account", "channel_live", "/channel/" + own + "/live"]);
    assert.deepEqual(await account({ signedIn: false }), ["account", "signedOut"]);
});

test("use the signed-in advanced settings when the account page has no channel link", async () => {
    assert.deepEqual(await account({ links: [own, own] }), ["account", "advanced", "/account_advanced", "channel_live", "/channel/" + own + "/live"]);
});

test("never select a channel from ambiguous or missing account data", async () => {
    for (const links of [[own, other], []]) {
        assert.deepEqual(await account({ links }), ["account", "advanced", "/account_advanced", links.length ? "ambiguous" : "missing"]);
    }
});

test("attach to either supported chat list only for the verified broadcast", () => {
    const video = "a".repeat(11);
    for (const selector of ["yt-live-chat-item-list-renderer #items", "yt-live-chat-app #items.yt-live-chat-item-list-renderer"]) {
        const list = {};
        const observed = [];
        vm.runInNewContext(script, {
            document: { querySelector: query => query.split(/,\s*/).includes(selector) ? list : null },
            location: { pathname: "/live_chat", search: "?v=" + video },
            sessionStorage: { getItem: key => key === "gdvChannel" ? own : video },
            whenAvailable: find => find(),
            observeChat: (channel, items) => observed.push([channel, items]),
            report: (event, data) => assert.deepEqual([event, data.step], ["progress", "chat_list"]),
            URLSearchParams,
        });
        assert.deepEqual(observed, [[own, list]]);
    }
});

test("only open the live chat of the signed-in channel and the current video", () => {
    const video = "a".repeat(11);
    const details = { videoId: video, channelId: own, isLiveContent: true, isLive: true };
    for (const [changes, expected] of [
        [{}, "/live_chat?is_popout=1&v=" + video],
        [{ channelId: other }, "offline"],
        [{ videoId: "b".repeat(11) }, "offline"],
        [{ isLive: false }, "offline"],
    ]) {
        const events = [];
        vm.runInNewContext(script, {
            window: { ytInitialPlayerResponse: { videoDetails: { ...details, ...changes } } },
            location: { pathname: "/watch", search: "?v=" + video, replace: path => events.push(path) },
            sessionStorage: { getItem: () => own, setItem() {} },
            whenAvailable: find => find(),
            report: (event, data) => events.push(event === "progress" ? data.step : event),
            URLSearchParams,
        });
        assert.deepEqual(events, ["player", expected]);
    }
});
