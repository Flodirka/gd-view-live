import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import { runInNewContext } from "node:vm";
import { test } from "node:test";

const channel = "UC" + "A".repeat(22);
const video = "B".repeat(11);
const twitchCount = '[data-a-target="animated-channel-viewers-count"]';
const twitchTitle = '[data-a-target="stream-title"]';

async function readStream(platform, { channel, path, search = "", url, storage = new Map(), nodes = {}, scripts = [] }) {
    const source = readFileSync(new URL(
        `../../adapter-${platform}/src/website-stream.js`, import.meta.url
    ), "utf8");
    const calls = [];
    const read = runInNewContext(source, {
        AbortSignal,
        URLSearchParams,
        location: { pathname: path, search },
        sessionStorage: { getItem: (key) => storage.get(key) ?? null },
        async fetch(path, options) {
            assert.equal(options.cache, "no-store");
            assert.equal(options.redirect, "error");
            calls.push(path);
            return { ok: true, text: async () => "<synthetic page>" };
        },
        document: {
            createElement(tag) {
                assert.equal(tag, "template");
                return {
                    content: {
                        querySelector: (selector) => nodes[selector] ?? null,
                        querySelectorAll: (selector) => {
                            assert.equal(selector, "script:not([src])");
                            return scripts.map(textContent => ({ textContent }));
                        },
                    },
                };
            },
        },
    });
    const data = await read(channel);
    assert.deepEqual(calls, url ? [url] : []);
    return JSON.parse(JSON.stringify(data));
}

test("Twitch reports only the exact live viewer count from the channel page", async () => {
    const args = { channel: "local", path: "/popout/local/chat", url: "/local" };
    async function read(nodes) {
        return readStream("twitch", { ...args, nodes });
    }
    const title = { [twitchTitle]: { textContent: "Test stream" } };
    assert.deepEqual(await read({ ...title, [twitchCount]: { textContent: "0" } }),
        { live: true, title: "Test stream", viewers: 0 });
    assert.deepEqual(await read({ ...title, [twitchCount]: { textContent: "1,987" } }),
        { live: true, title: "Test stream", viewers: 1987 });
    assert.deepEqual(await read({ ...title, [twitchCount]: { textContent: "1.9K" } }),
        { live: true, title: "Test stream" });
    assert.deepEqual(await read({ ...title, ".channel-status-info--live": {} }),
        { live: true, title: "Test stream" });
    assert.deepEqual(await read({ ...title, ".channel-root__player--offline": {} }),
        { live: false });
    assert.deepEqual(await read({}), {});
    assert.deepEqual(await readStream("twitch", { ...args, channel: "different", url: undefined }), {});
});

test("YouTube ties the watch response to the current account and broadcast", async () => {
    const storage = new Map([["gdvChannel", channel], ["gdvVideo", video]]);
    const args = { channel, path: "/live_chat", search: "?v=" + video, url: "/watch?v=" + video, storage };
    const details = { videoId: video, channelId: channel, isLiveContent: true, title: "Test stream", viewCount: "500000" };
    async function read(videoDetails, live, count) {
        const player = { videoDetails, microformat: { playerMicroformatRenderer: { liveBroadcastDetails: { isLiveNow: live } } } };
        const rows = [{ videoPrimaryInfoRenderer: { viewCount: { videoViewCountRenderer: count } } }];
        const data = { contents: { twoColumnWatchNextResults: { results: { results: { contents: rows } } } } };
        const scripts = [`var ytInitialPlayerResponse = ${JSON.stringify(player)};`, `var ytInitialData = ${JSON.stringify(data)};`];
        return readStream("youtube", { ...args, scripts });
    }
    const count = { isLive: true, originalViewCount: "0" };
    assert.deepEqual(await read(details, true, count), { live: true, title: "Test stream", viewers: 0 });
    assert.deepEqual(await read(details, true, { ...count, originalViewCount: "42" }),
        { live: true, title: "Test stream", viewers: 42 });
    assert.deepEqual(await read(details, true, { ...count, isLive: false }),
        { live: true, title: "Test stream" });
    assert.deepEqual(await read(details, true, {}), { live: true, title: "Test stream" });
    assert.deepEqual(await read(details, false, count), { live: false });
    assert.deepEqual(await read(details, undefined, count), {});
    assert.deepEqual(await read({ ...details, channelId: "UC" + "C".repeat(22) }, true, count), {});
    assert.deepEqual(await read({ ...details, videoId: "D".repeat(11) }, true, count), {});
    assert.deepEqual(await readStream("youtube", { ...args, storage: new Map(), url: undefined }), {});
});
