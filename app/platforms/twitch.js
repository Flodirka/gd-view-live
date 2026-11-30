// Twitch adapter. Website mode reads the popout chat; API mode uses the user's own Twitch app.
(function (root) {
	'use strict';

	var kit = root.GDVPlatformKit;

	root.GDVPlatforms.register({
		id: 'twitch',
		support: 'tested',
		types: ['twitch'],
		input: { parse: kit.input.handleOrUrl },
		modes: ['website', 'api'],
		capabilities: {
			capture: { chat: true },
			send: { maxLength: 500 },
			signin: { website: true, api: true }
		},
		signin: {
			provider: 'twitch',
			ready: function (apps) { return !!(apps && apps.twitch && apps.twitch.clientId); },
			// The accounts signed in through the app: { api, web } logins, or null.
			account: function () { return kit.invoke('gdv:twitch-account'); },
			// A Twitch channel reads and sends as the account signed in for its connection mode.
			bind: function (source, account) {
				if (!account) return null;
				var login = source.connectionMode === 'websocket' ? (account.api || account.web) : (account.web || account.api);
				return login && String(source.username || '').toLowerCase() !== login.toLowerCase() ? { username: login } : null;
			},
			// Starts the sign-in inside the running API page; the page opens the system browser.
			startApi: async function (source) {
				if (source.status !== 'active') {
					var started = await kit.engine('startSource', { sourceId: source.id });
					if (!started.ok) return started;
				}
				for (var i = 0; i < 20; i++) {
					var r = await kit.invoke('gdv:twitch-signin');
					if (r && r.ok) return { ok: true, pending: true };
					if (r && r.reason === 'missing_client_id') return { ok: false, code: 'missing_app' };
					await kit.wait(750);
				}
				return { ok: false, code: 'failed' };
			}
		}
	});
})(typeof window !== 'undefined' ? window : this);
