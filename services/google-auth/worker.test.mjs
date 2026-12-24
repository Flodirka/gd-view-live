import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import worker from "./worker.mjs";

const env = { GOOGLE_CLIENT_ID: "fixture-id", GOOGLE_CLIENT_SECRET: "fixture-secret" };
const realFetch = globalThis.fetch;
afterEach(() => { globalThis.fetch = realFetch; });

function google(status, body) {
    const sent = [];
    globalThis.fetch = async (address, options) => {
        sent.push({ address, fields: Object.fromEntries(options.body) });
        return new Response(JSON.stringify(body), { status, headers: { "set-cookie": "a=b" } });
    };
    return sent;
}

function post(fields, settings = env, path = "/token") {
    const body = new URLSearchParams(fields).toString();
    return worker.fetch(new Request("https://auth.test.invalid" + path, {
        method: "POST",
        body,
        headers: { "content-length": String(body.length), "content-type": "application/x-www-form-urlencoded" },
    }), settings);
}

const code = {
    grant_type: "authorization_code", client_id: "fixture-id", code: "c0de",
    redirect_uri: "http://127.0.0.1:1234/auth/google", code_verifier: "verifier",
};
const refresh = { grant_type: "refresh_token", client_id: "fixture-id", refresh_token: "r1" };

test("the code exchange adds the secret and forwards only known fields", async () => {
    const sent = google(200, { access_token: "a1", refresh_token: "r1" });
    const answer = await post({ ...code, client_secret: "other", extra: "x" });
    assert.equal(answer.status, 200);
    assert.deepEqual(await answer.json(), { access_token: "a1", refresh_token: "r1" });
    assert.equal(answer.headers.get("cache-control"), "no-store");
    assert.equal(answer.headers.get("set-cookie"), null);
    assert.equal(sent[0].address, "https://oauth2.googleapis.com/token");
    assert.deepEqual(sent[0].fields, { ...code, client_secret: "fixture-secret" });
});

test("the refresh adds the secret", async () => {
    const sent = google(200, { access_token: "a2" });
    assert.equal((await post(refresh)).status, 200);
    assert.deepEqual(sent[0].fields, { ...refresh, client_secret: "fixture-secret" });
});

test("a Google refusal keeps its status and reason", async () => {
    google(400, { error: "invalid_grant" });
    const answer = await post(refresh);
    assert.equal(answer.status, 400);
    assert.deepEqual(await answer.json(), { error: "invalid_grant" });
});

test("a refused request never reaches Google", async () => {
    const sent = google(200, {});
    const cases = [
        [post({ ...code, client_id: "another" }), 400],
        [post({ ...code, code_verifier: "" }), 400],
        [post({ ...refresh, grant_type: "password" }), 400],
        [post({ ...refresh, grant_type: "constructor" }), 400],
        [post({ ...refresh, refresh_token: "x".repeat(9000) }), 413],
        [post(refresh, { GOOGLE_CLIENT_ID: "fixture-id" }), 503],
        [post(refresh, env, "/"), 404],
        [worker.fetch(new Request("https://auth.test.invalid/token"), env), 405],
    ];
    for (const [answer, status] of cases) {
        const response = await answer;
        assert.equal(response.status, status);
        assert.ok(!(await response.text()).includes("fixture-secret"));
    }
    assert.equal(sent.length, 0);
});

test("an unreachable Google answers a temporary error", async () => {
    globalThis.fetch = async () => { throw new Error("fixture-secret"); };
    const answer = await post(refresh);
    assert.equal(answer.status, 502);
    assert.deepEqual(await answer.json(), { error: "temporarily_unavailable" });
});
