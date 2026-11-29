'use strict';

// Blocks every request to Social Stream Ninja and VDO.Ninja servers from an Electron session, WebSockets included.
// Electron keeps one onBeforeRequest listener per session, so this module owns it;
// other features add their rules through addRule() instead of registering their own.

const UPSTREAM_DOMAINS = ['socialstream.ninja', 'vdo.ninja'];
const UPSTREAM_FILTERS = [];
UPSTREAM_DOMAINS.forEach((domain) => ['*', 'ws', 'wss'].forEach((scheme) => UPSTREAM_FILTERS.push(scheme + '://' + domain + '/*', scheme + '://*.' + domain + '/*')));
const sessions = new WeakMap();
const loggedHosts = new Set();

function isUpstreamUrl(value) {
    try {
        const host = new URL(String(value || '')).hostname.toLowerCase();
        return UPSTREAM_DOMAINS.some((domain) => host === domain || host.endsWith('.' + domain));
    } catch (_) {
        return false;
    }
}

function register(ses, state) {
    const urls = UPSTREAM_FILTERS.concat(...state.rules.map((rule) => rule.urls));
    ses.webRequest.onBeforeRequest({ urls }, (details, callback) => {
        if (isUpstreamUrl(details.url)) {
            const host = new URL(details.url).hostname;
            if (!loggedHosts.has(host)) {
                loggedHosts.add(host);
                console.log('[Upstream guard] Blocked request to', host);
            }
            return callback({ cancel: true });
        }
        for (const rule of state.rules) {
            try {
                const decision = rule.handler(details);
                if (decision) return callback(decision);
            } catch (_) { }
        }
        return callback({});
    });
}

function install(ses) {
    if (!ses || !ses.webRequest || sessions.has(ses)) return;
    const state = { rules: [] };
    sessions.set(ses, state);
    register(ses, state);
}

function addRule(ses, urls, handler) {
    install(ses);
    const state = sessions.get(ses);
    if (!state) return;
    state.rules.push({ urls, handler });
    register(ses, state);
}

module.exports = { isUpstreamUrl, install, addRule };
