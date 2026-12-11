// Parity harness: runs the 0.2.7 YouTube API-mode chain on Data API answers
// and prints what the page would send to the core. The chain is the shipped
// code of app/sources/websocket/youtube.html, cut from the page by function
// name: processLiveChatResponseData and every function it reaches that maps
// an item to a message or a delete. Only page parts these functions reach
// (DOM, rich chat sync of the page's web chat, timers) are stubs.
//
// Run from the repository root:
//   node rust/crates/adapter-youtube/parity/youtube.mjs <case.json>
// A case is {settings, shorts, videoId, answers}: `answers` are liveChat
// message answers ({items}), handled in order.
// Output: one JSON line per item the page sends, {"message": …} or
// {"delete": …}.
//
// Owner decision (2026-12-10): the sticker list is a download, not part of
// the app; the case gives it as `stickers` ({id: address}).

import fs from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const page = fs.readFileSync(path.join(root, 'app/sources/websocket/youtube.html'), 'utf8');
const input = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));

function cut(name) {
  const match = new RegExp(`(?:async\\s+)?function\\s+${name}\\s*\\(`).exec(page);
  if (!match) throw new Error(`missing ${name}`);
  let body = match.index + match[0].length;
  for (let parens = 1; parens > 0; body++) {
    if (page[body] === '(') parens++;
    if (page[body] === ')') parens--;
  }
  let depth = 0;
  for (let i = page.indexOf('{', body); i < page.length; i++) {
    if (page[i] === '{') depth++;
    if (page[i] === '}' && --depth === 0) return page.slice(match.index, i + 1);
  }
  throw new Error(`unbalanced ${name}`);
}

const names = [
  'processLiveChatResponseData', 'normalizeLiveChatMessageItem', 'normalizeLiveChatType',
  'getYouTubeMessageKey', 'extractYouTubeGiftMetadata', 'parseYouTubeGiftInteger',
  'normalizeYouTubeBanType', 'normalizeYouTubeBanDurationSeconds',
  'rememberDeletedYouTubeMessage', 'forwardYouTubeDelete', 'processYouTubeUserBanned',
  'queueMessage', 'processQueuedMessageData', 'processMessage', 'pushMessage',
  'preserveKnownModerator', 'processSuperChat', 'processYouTubeGift',
  'deriveMembershipEventContext', 'processMembership', 'processGiftRedemption',
  'processGiftPurchase', 'processNewSponsorship', 'processMemberMilestone',
  'processSuperSticker', 'getTranslation', 'hasConfiguredTranslation',
  'chooseTranslatedAlertText', 'applySourceIdentity', 'escapeHtml', 'strictEscapeHtml',
  'replaceEmojis', 'rememberChannelName', 'lookupChannelName', 'stripHtmlContent',
  'truncatePreviewText', 'rememberChatMessage', 'lookupChatMessage', 'repliesAreExcluded',
  'resolveReplyContext',
];

// A template element as stripHtmlContent uses it: the text of the markup.
class Element {
  constructor() { this.innerHTML = ''; this.dataset = {}; }
  get content() {
    const html = this.innerHTML;
    return { textContent: html.replace(/<[^>]*>/g, '').replace(/&nbsp;/g, ' ')
      .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"')
      .replace(/&#0?39;/g, "'").replace(/&amp;/g, '&') };
  }
  get textContent() { return this.content.textContent; }
  setAttribute() {}
}

const out = [];
const scope = `
  const console = { log() {}, warn() {}, error() {}, debug() {}, info() {} };
  const document = {
    getElementById: () => new Element(),
    createElement: () => new Element(),
    querySelector: () => null,
    querySelectorAll: () => [],
  };
  const window = { dispatchEvent(event) {
    if (event.type === 'youtubeMessage') out.push({ message: JSON.parse(JSON.stringify(event.detail)) });
    if (event.type === 'youtubeDelete') out.push({ delete: JSON.parse(JSON.stringify(event.detail)) });
  } };
  class CustomEvent { constructor(type, init) { this.type = type; this.detail = init.detail; } }
  var settings = input.settings || {};
  var youtubeShorts = !!input.shorts;
  var videoId = input.videoId;
  var currentStream = { id: input.videoId };
  var liveChatId = 'chat';
  var isPageVisible = false;
  var currentSourceName = '';
  var currentSourceImage = '';
  var lastMessageTime = null;
  const lastMessageTimeIds = new Set();
  var initialBacklogProcessing = false;
  var initialBacklogTimestamp = null;
  var messageQueue = [];
  var messageContextCache = new Map();
  var messageCacheOrder = [];
  const MAX_CACHED_CHAT_MESSAGES = 500;
  var channelNameCache = new Map();
  var shortcutMap = new Map();
  var channelShortcutMap = new Map();
  var unicodeMap = new Map();
  var EMOTELIST = false;
  const youtubeApiMessageIds = new Map();
  const deletedYouTubeMessageIds = new Set();
  const pendingYouTubeMessages = new Set();
  const cancelledYouTubeMessages = new WeakSet();
  const youtubeBanCommands = new Map();
  const LIVE_CHAT_MAX_RESULTS = 500;
  var missingLiveChatCount = 0, youtubeRecommendedInterval = 5000, lastSuccessfulPollTime = 0;
  var nextPageToken = null, consecutiveMaxMessages = 0, consecutiveEmptyPolls = 0;
  var slowerPollingMode = false, quickPollCount = 0, fetchTimeout = null;
  const YOUTUBE_SUPER_STICKER_IMAGES = input.stickers || {};
  function getLiveChatConnection() { return { videoId: input.videoId, chatId: 'chat' }; }
  function isCurrentLiveChatConnection() { return true; }
  function syncYouTubeRichChatData() { return Promise.resolve(); }
  function liveChatItemNeedsRichEmojiSync() { return false; }
  function getRichMessageForMessageData() { return null; }
  function getRichBadgesForMessageData() { return []; }
  function messageDataNeedsRichChannelEmojiResolution() { return false; }
  function messageDataNeedsRichBadgeResolution() { return false; }
  function addEvent() {}
  function updatePollSpinner() {}
  function scheduleLiveChatStreamReconnect() {}
  ${names.map(cut).join('\n')}
  return { processLiveChatResponseData };
`;
const run = new Function('input', 'out', 'Element', scope)(input, out, Element);

for (const answer of input.answers) {
  await run.processLiveChatResponseData(answer, {});
}
for (const item of out) console.log(JSON.stringify(item));
