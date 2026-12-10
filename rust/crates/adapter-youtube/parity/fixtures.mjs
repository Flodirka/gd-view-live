// Writes the YouTube API-mode fixtures (contract/fixtures-youtube) from the
// parity cases. Each fixture hands a case's Data API chat answers to the
// YouTube stand-in of gdv-fixture-host and expects, at the window listener,
// every item that 0.2.7 publishes for them: the rows of the case's
// .out.jsonl, which youtube.mjs makes from the shipped 0.2.7 page code, as
// the 0.2.7 hub publishes them (fixtures/published.mjs). Regenerate the
// .out.jsonl files first when a case changes.
//
// Run from the repository root:
//   node rust/crates/adapter-youtube/parity/fixtures.mjs

import fs from 'node:fs';
import path from 'node:path';
import { expectSteps, ignore, listeners } from '../../fixtures/published.mjs';

const cases = 'rust/crates/adapter-youtube/parity/cases';
const out = 'contract/fixtures-youtube';

// The scopes the adapter asks for (lib.rs SCOPES), and the write scope.
const lib = fs.readFileSync('rust/crates/adapter-youtube/src/lib.rs', 'utf8');
const writeScope = lib.match(/WRITE_SCOPE: &str = "([^"]+)"/)[1];
const scopes = [...lib.match(/pub const SCOPES[^=]*=\s*&\[([^\]]*)\]/)[1].matchAll(/"([^"]+)"|WRITE_SCOPE/g)]
  .map((m) => m[1] || writeScope);

function load(name) {
  const input = JSON.parse(fs.readFileSync(path.join(cases, `${name}.json`), 'utf8'));
  const rows = fs.readFileSync(path.join(cases, `${name}.out.jsonl`), 'utf8')
    .split('\n').filter(Boolean).map((line) => JSON.parse(line));
  return { input, rows };
}

function sourceStep(input, grant = scopes) {
  return {
    platform: {
      method: 'youtube_source',
      params: {
        scopes: grant,
        input: input.shorts ? `https://www.youtube.com/shorts/${input.videoId}` : '',
        ...(input.stickers ? { stickers: input.stickers } : {}),
      },
    },
  };
}

function settings(input) {
  return { ...(input.settings || {}), ...(input.stickers ? { youtube_sticker_images: true } : {}) };
}

function fixture(name, covers, caseName) {
  const { input, rows } = load(caseName);
  return {
    covers,
    ignore,
    listeners,
    name,
    settings: settings(input),
    steps: [
      sourceStep(input),
      { platform: { method: 'youtube_items', params: { answers: input.answers } } },
      ...expectSteps(rows),
      { expect_none: { listener: 'window', wait_ms: 1200 } },
    ],
    timeout_ms: 5000,
  };
}

// A reply from a relay client goes into the broadcast's chat as the signed-in
// account; with read-only access nothing goes out.
function replyFixture(name, grant, sends) {
  const { input } = load('chat-lines');
  return {
    covers: ['B1:relay-reply', 'B7:send-route'],
    ignore,
    listeners,
    name,
    settings: {},
    steps: [
      sourceStep(input, grant),
      { send: { listener: 'window', frame: { dockInput: true, response: 'hello from the relay', tid: 72 } } },
      { sleep: 800 },
      { platform: { method: 'youtube_sends', params: {} } },
      { expect_response: { frame: sends } },
    ],
    timeout_ms: 5000,
  };
}

const sent = {
  snippet: { liveChatId: 'chat_one', type: 'textMessageEvent', textMessageDetails: { messageText: 'hello from the relay' } },
};

const fixtures = [
  fixture('youtube-api-chat', ['B2:capture-message', 'B2:capture-html', 'B2:capture-badges'], 'chat-lines'),
  fixture('youtube-api-chat-text-only', ['B2:capture-textonly'], 'chat-text-only'),
  fixture('youtube-api-chat-member-only', ['B2:capture-message'], 'chat-member-only'),
  fixture('youtube-api-events', ['B2:capture-events', 'B2:capture-donation'], 'events'),
  fixture('youtube-api-events-text-only-shorts', ['B2:capture-events', 'B2:capture-textonly'], 'events-text-only'),
  replyFixture('youtube-api-reply', scopes, [sent]),
  replyFixture('youtube-api-reply-read-only', scopes.filter((scope) => scope !== writeScope), []),
];

fs.mkdirSync(out, { recursive: true });
for (const item of fixtures) {
  fs.writeFileSync(path.join(out, `${item.name}.json`), JSON.stringify(item, null, 2) + '\n');
}
console.log(`${fixtures.length} fixtures in ${out}`);
