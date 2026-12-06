// Parity harness: runs the 0.2.7 EventSub mapping (`handleEventSubNotification`
// and the functions it calls, cut from app/sources/websocket/twitch.js) on
// EventSub frames and prints what the page would send to the core. Only the
// page parts these functions reach (Helix fetch, chrome.runtime) are stubs.
//
// Run from the repository root:
//   node rust/crates/adapter-twitch/parity/eventsub.mjs <case.json>
// A case is {signedIn, settings, users, names, frames}. `names` holds the
// display names the chat already remembered (login → name).
// Output: one JSON line per item the page sends, {"message": …} or
// {"delete": …}.

import fs from 'node:fs';
import { cut } from './twitch-source.mjs';

const input = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));

const names = [
  'getTranslation', 'formatTranslation', 'getSubscriberLabel', 'formatBitAmount',
  'normalizeTwitchLogin', 'rememberTwitchDisplayName', 'getRememberedTwitchDisplayName',
  'normalizeTwitchBanDurationSeconds', 'getTwitchProfileUrl', 'pushTwitchBanMetaEvent',
  'pushDeleteMessage', 'getUserInfo', 'normalizeHypeTrainNumber',
  'normalizeHypeTrainContribution', 'normalizeHypeTrainContributions', 'toTimestampMs',
  'buildHypeTrainMeta', 'getEventSubMessageText', 'getEventSubUserAvatarUrl',
  'forwardEventSubCheer', 'buildPowerUpMeta', 'forwardEventSubPowerUp',
  'handleEventSubNotification',
];
const out = [];
const scope = `
  const console = { log() {}, warn() {}, error() {}, debug() {}, info() {} };
  const settings = input.settings || {};
  var userDetails = {};
  var userDetailsById = {};
  const twitchDisplayNameByLogin = new Map();
  const pendingTwitchMessages = new Set();
  const TWITCH_DELAYTWITCH_MS = 3000;
  const TWITCH_DELETE_DELAY_BUFFER_MS = 0;
  let lastKnownFollowers = null;
  let lastKnownSubscribers = null;
  function addEvent() {}
  function getStoredToken() { return input.signedIn ? 'token' : null; }
  async function fetchTwitchUserProfile(url) {
    const query = new URL(url).searchParams;
    const users = Object.values(input.users || {});
    const user = users.find((entry) => entry.login === query.get('login'));
    return { data: user ? [user] : [] };
  }
  function pushMessage(data) { out.push({ message: JSON.parse(JSON.stringify(data)) }); }
  function sendDeleteMessage(data) { out.push({ delete: JSON.parse(JSON.stringify(data)) }); }
  ${names.map(cut).join('\n')}
  for (const [login, name] of Object.entries(input.names || {})) {
    rememberTwitchDisplayName(login, name);
  }
  return { handleEventSubNotification };
`;
const page = new Function('input', 'out', scope)(input, out);

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
for (const frame of input.frames) {
  if (frame.metadata && frame.metadata.message_type === 'notification') {
    try {
      page.handleEventSubNotification(frame.payload);
    } catch (_) {
      // 0.2.7 drops a frame its handler throws on.
    }
  }
  await settle();
}
await settle();
for (const item of out) console.log(JSON.stringify(item));
