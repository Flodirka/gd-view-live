// Parity harness: runs the 0.2.7 Twitch API-mode chain on raw IRC lines and
// prints what the page would send to the core. The chain is the shipped code,
// loaded from app/: tmi.js (parse and events), app/providers/twitch/chatClient.js
// (normalizers) and the twitch.js functions that map a normalized payload to
// a message or a delete. Only the page parts these functions reach (DOM,
// Helix fetch, chrome.runtime) are stubs.
//
// Run from the repository root:
//   node rust/crates/adapter-twitch/parity/irc.mjs <case.json>
// A case is {channel, channelId, signedIn, settings, users, badges, lines}.
// Output: one JSON line per item the page sends, {"message": …} or
// {"delete": …}.

import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const root = process.cwd();
const read = (file) => fs.readFileSync(path.join(root, file), 'utf8');
const input = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));

// A minimal DOM: textContent → innerHTML escapes as a browser does.
class Element {
  constructor() { this._html = ''; this.childNodes = []; this.style = {}; }
  set textContent(value) {
    this._html = String(value).replace(/&/g, '&amp;').replace(/</g, '&lt;')
      .replace(/>/g, '&gt;').replace(/ /g, '&nbsp;');
  }
  get innerHTML() { return this._html; }
  set innerHTML(value) { this._html = String(value); }
  appendChild(node) { this.childNodes.push(node); return node; }
  remove() {}
}
const textarea = new Element();
globalThis.document = {
  createElement: () => new Element(),
  querySelector: () => textarea,
  getElementById: () => null,
};

const tmi = new Function(read('app/shared/vendor/tmi.js') + '\nreturn tmi;')();
const chatModule = await import(pathToFileURL(path.join(root, 'app/providers/twitch/chatClient.js')));
const emoteModule = await import(pathToFileURL(path.join(root, 'app/shared/utils/twitchEmotes.js')));

// The twitch.js functions this chain runs, cut from the file by name.
const twitchSource = read('app/sources/websocket/twitch.js');
function cut(name) {
  const match = new RegExp(`(?:async\\s+)?function\\s+${name}\\s*\\(`).exec(twitchSource);
  if (!match) throw new Error(`missing ${name}`);
  // The body starts after the parameter list, which may hold `= {}`.
  let depth = 0;
  let body = match.index + match[0].length;
  for (let parens = 1; parens > 0; body++) {
    if (twitchSource[body] === '(') parens++;
    if (twitchSource[body] === ')') parens--;
  }
  for (let i = twitchSource.indexOf('{', body); i < twitchSource.length; i++) {
    if (twitchSource[i] === '{') depth++;
    if (twitchSource[i] === '}' && --depth === 0) return twitchSource.slice(match.index, i + 1);
  }
  throw new Error(`unbalanced ${name}`);
}
const botLogins = /const TWITCH_BOT_LOGINS = new Set\(\[[\s\S]*?\]\);/.exec(twitchSource)[0];
const names = [
  'getTranslation', 'formatTranslation', 'getSubscriberLabel', 'formatBitAmount',
  'pickSourceControlMessageId', 'getUserInfo', 'getUserInfoById', 'normalizeTwitchLogin',
  'rememberTwitchDisplayName', 'getRememberedTwitchDisplayName',
  'normalizeTwitchBanDurationSeconds', 'getTwitchProfileUrl', 'pushTwitchBanMetaEvent',
  'pushDeleteMessage', 'attachTmiModerationDeleteHandlers', 'badgesToString',
  'serializeTwitchEmotesForLegacy', 'convertChatPayloadToLegacyMessage',
  'convertMembershipPayloadToUserNotice', 'handleNormalizedChatMessage',
  'handleNormalizedWatchStreak', 'handleNormalizedMembership', 'handleNormalizedRaid',
  'handleNormalizedClear', 'replaceEmotesWithImages', 'fallbackParseTwitchEmotes',
  'legacyRenderNativeEmotes', 'renderNativeEmotesWithFallback', 'escapeHtml',
  'getTwitchMessageText', 'getTwitchAvatarImage', 'getTwitchMessageSourceInfo',
  'processMessage', 'processUserNotice', 'isBotBadgeId', 'hasTwitchBotBadge', 'parseBadges',
  'processBadgeData', 'toTimestampMs',
];
const out = [];
const scope = `
  const console = { log() {}, warn() {}, error() {}, debug() {}, info() {} };
  ${botLogins}
  const settings = input.settings || {};
  let channel = input.channel;
  let currentChannelId = input.channelId || null;
  const channels = {};
  var userDetails = {};
  var userDetailsById = {};
  const twitchDisplayNameByLogin = new Map();
  const pendingTwitchMessages = new Set();
  const TWITCH_DELAYTWITCH_MS = 3000;
  const TWITCH_DELETE_DELAY_BUFFER_MS = 0;
  const twitchBanCommands = new Map();
  const activeSubscriptions = new Set(input.activeSubscriptions || []);
  let followerDeliveryTail = null;
  let EMOTELIST = null;
  const { renderTwitchNativeEmotes, parseTwitchEmotes, stringifyTwitchEmotes } = emoteModule;
  function followerChecksEnabled() { return false; }
  function noteTwitchChatEcho() {}
  function addEvent() {}
  function getStoredToken() { return input.signedIn ? 'token' : null; }
  async function fetchTwitchUserProfile(url) {
    const query = new URL(url).searchParams;
    const users = Object.values(input.users || {});
    const user = query.has('id')
      ? users.find((entry) => entry.id === query.get('id'))
      : users.find((entry) => entry.login === query.get('login'));
    return { data: user ? [user] : [] };
  }
  function pushMessage(data) {
    if (data.event === 'viewer_update' && !(settings.showviewercount || settings.hypemode)) return;
    out.push({ message: JSON.parse(JSON.stringify(data)) });
  }
  function sendDeleteMessage(data) { out.push({ delete: JSON.parse(JSON.stringify(data)) }); }
  ${names.map(cut).join('\n')}
  let globalBadges = null;
  let channelBadges = null;
  if (input.signedIn && input.badges) {
    globalBadges = processBadgeData(input.badges.global || []);
    channelBadges = processBadgeData(input.badges.channel || []);
  }
  return { attachTmiModerationDeleteHandlers, handleNormalizedChatMessage,
    handleNormalizedWatchStreak, handleNormalizedMembership, handleNormalizedRaid,
    handleNormalizedClear };
`;
const page = new Function('input', 'out', 'emoteModule', scope)(input, out, emoteModule);

const client = new tmi.Client({
  options: { debug: false, skipUpdatingEmotesets: true },
  connection: { secure: true, reconnect: false },
  channels: [`#${input.channel}`],
});
client.connect = async () => {};
client.log = { info() {}, warn() {}, error() {}, debug() {}, trace() {}, fatal() {} };
page.attachTmiModerationDeleteHandlers(client);
const chatClient = chatModule.createTwitchChatClient({
  logger: { debug() {}, info() {}, warn() {}, error() {} },
  // Owner decision R5 (2026-12-06): no upstream avatar address; `chatimg` is
  // "" without a Helix profile.
  formatters: { now: () => 1700000000000, avatarUrl: () => '' },
  clientFactory: async () => client,
});
const { EVENTS } = chatClient;
chatClient.on(EVENTS.MESSAGE, (payload) => page.handleNormalizedChatMessage(payload));
chatClient.on(EVENTS.WATCH_STREAK, (payload) => page.handleNormalizedWatchStreak(payload));
chatClient.on(EVENTS.MEMBERSHIP, (payload) => page.handleNormalizedMembership(payload));
chatClient.on(EVENTS.RAID, (payload) => page.handleNormalizedRaid(payload));
chatClient.on(EVENTS.CLEAR_CHAT, (payload) => page.handleNormalizedClear(payload));
await chatClient.connect({ channel: input.channel });

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
for (const line of input.lines) {
  client._onMessage({ data: line });
  await settle();
}
await settle();
for (const item of out) console.log(JSON.stringify(item));
