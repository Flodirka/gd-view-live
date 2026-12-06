// Writes the raw-frame Twitch fixtures (contract/fixtures-twitch) from the
// parity cases. Each fixture feeds a case's raw IRC lines or EventSub frames
// to the Twitch stand-in of gdv-fixture-host and expects, at the window
// listener, every item that 0.2.7 publishes for them: the rows of the case's
// .out.jsonl, which irc.mjs and eventsub.mjs make from the shipped 0.2.7 page
// code, passed through the relay sanitizer of the 0.2.7 hub
// (app/libs/objects.js; app/background.js 8418-8445, 8578). Regenerate the
// .out.jsonl files first when a case changes.
//
// Run from the repository root:
//   node rust/crates/adapter-twitch/parity/fixtures.mjs

import fs from 'node:fs';
import path from 'node:path';

const cases = 'rust/crates/adapter-twitch/parity/cases';
const out = 'contract/fixtures-twitch';
const token = 'fixture-main-token';

// The main scopes as the adapter asks for them (lib.rs MAIN_SCOPES).
const lib = fs.readFileSync('rust/crates/adapter-twitch/src/lib.rs', 'utf8');
const scopes = [...lib.match(/MAIN_SCOPES[^=]*=\s*&\[([^\]]*)\]/)[1].matchAll(/"([^"]+)"/g)]
  .map((m) => m[1]);

// The 0.2.7 hub sanitizer, loaded from the shipped file.
const sanitizer = new Function(
  fs.readFileSync('app/libs/objects.js', 'utf8') + '\nreturn { filterXSS, sanitizeRelayPayloadFields };',
)();

// What the 0.2.7 hub makes of one page message before it publishes it.
function published(message) {
  const out = { ...message };
  if (out.chatname) out.chatname = sanitizer.filterXSS(out.chatname);
  if (out.chatmessage && !out.textonly) out.chatmessage = sanitizer.filterXSS(out.chatmessage);
  return sanitizer.sanitizeRelayPayloadFields(out);
}

const listeners = [{ id: 'window', in: 4, join: '$room', out: 3 }];
// The hub sets these on every message: the dock channel and the source id.
const ignore = ['$.out', '$.tid'];

function load(name) {
  const input = JSON.parse(fs.readFileSync(path.join(cases, `${name}.json`), 'utf8'));
  const rows = fs.readFileSync(path.join(cases, `${name}.out.jsonl`), 'utf8')
    .split('\n').filter(Boolean).map((line) => JSON.parse(line));
  return { input, rows };
}

function users(input) {
  const all = { ...(input.users || {}) };
  if (input.signedIn) {
    // Helix Get Users names the program of the channel; the stand-in data of
    // the case has no such field.
    all.test_channel = { ...(all.test_channel || { id: '1001', login: 'test_channel' }), broadcaster_type: 'affiliate' };
  }
  return all;
}

function sourceStep(input) {
  const signedIn = Boolean(input.signedIn);
  return {
    platform: {
      method: 'twitch_source',
      params: {
        token: signedIn ? token : null,
        answers: {
          tokens: signedIn
            ? { [token]: { client_id: 'client-one', login: 'test_channel', user_id: '1001', scopes } }
            : {},
          users: users(input),
          badges: input.badges || { global: [], channel: [] },
          // The IRC cases record the IRC copies of events: the account gets
          // no subscription. The active-subscription case gets every one.
          subscribe_status: input.activeSubscriptions || !input.lines ? 202 : 403,
        },
      },
    },
  };
}

function expectSteps(rows) {
  return rows.map((row) => ({
    expect_next: { listener: 'window', frame: row.message ? published(row.message) : { delete: row.delete } },
  }));
}

function fixture(name, covers, caseName) {
  const { input, rows } = load(caseName);
  const frames = input.lines ? { chat: input.lines } : { events: input.frames };
  return {
    covers,
    ignore,
    listeners,
    name,
    settings: input.settings || {},
    steps: [
      sourceStep(input),
      { platform: { method: 'twitch_frames', params: frames } },
      ...expectSteps(rows),
      { expect_none: { listener: 'window', wait_ms: 1200 } },
    ],
    timeout_ms: 5000,
  };
}

// A reply from a relay client goes out through Helix as the main account;
// a reply over 500 characters goes out as parts split at spaces.
function replyFixture(name, text, parts) {
  const { input } = load('irc-signed-in');
  return {
    covers: ['B1:relay-reply', 'B7:send-route'],
    ignore,
    listeners,
    name,
    settings: {},
    steps: [
      sourceStep({ ...input, lines: input.lines }),
      { send: { listener: 'window', frame: { dockInput: true, response: text, tid: 72 } } },
      { sleep: 350 * parts.length + 500 },
      { platform: { method: 'twitch_sends', params: {} } },
      {
        expect_response: {
          frame: parts.map((message) => ({ broadcaster_id: '1001', sender_id: '1001', message })),
        },
      },
    ],
    timeout_ms: 5000,
  };
}

const long = Array.from({ length: 120 }, (_, i) => `word${i}`).join(' ');
// buildTwitchMessageTextPlan (app/sources/websocket/twitch.js 3012-3028).
function split(text, max) {
  const parts = [];
  let rest = Array.from(text);
  while (rest.length > max) {
    let cut = rest.slice(0, max).lastIndexOf(' ');
    if (cut <= 0) cut = max;
    parts.push(rest.slice(0, cut).join(''));
    rest = rest.slice(cut + (rest[cut] === ' ' ? 1 : 0));
  }
  if (rest.length) parts.push(rest.join(''));
  return parts;
}

const fixtures = [
  fixture('twitch-api-chat-guest', ['B2:capture-message', 'B2:capture-html', 'B2:capture-badges'], 'irc-signed-out'),
  fixture('twitch-api-chat-signed-in', ['B2:capture-message', 'B2:capture-badges', 'B2:capture-donation', 'B2:capture-events'], 'irc-signed-in'),
  fixture('twitch-api-chat-text-only', ['B2:capture-textonly'], 'irc-text-only'),
  fixture('twitch-api-chat-filters', ['B2:capture-message'], 'irc-filters'),
  fixture('twitch-api-chat-eventsub-active', ['B2:capture-events'], 'irc-eventsub-active'),
  fixture('twitch-api-events', ['B2:capture-events', 'B2:capture-donation'], 'eventsub-signed-in'),
  fixture('twitch-api-events-text-only', ['B2:capture-events', 'B2:capture-textonly'], 'eventsub-text-only'),
  fixture('twitch-api-events-hidden', ['B2:capture-events'], 'eventsub-hide-events'),
  replyFixture('twitch-api-reply', 'hello from the relay', ['hello from the relay']),
  replyFixture('twitch-api-reply-long', long, split(long, 500)),
];

fs.mkdirSync(out, { recursive: true });
for (const item of fixtures) {
  fs.writeFileSync(path.join(out, `${item.name}.json`), JSON.stringify(item, null, 2) + '\n');
}
console.log(`${fixtures.length} fixtures in ${out}`);
