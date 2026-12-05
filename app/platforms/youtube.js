// YouTube adapter. Website mode reads live_chat; API mode uses the user's own Google OAuth client.
(function (root) {
	'use strict';

	var kit = root.GDVPlatformKit;

	// The channel handle or ID in a YouTube channel address; empty for a single video or chat address.
	function channelOf(url) {
		try {
			var u = new URL(url);
			if (!/(^|\.)youtube\.com$/i.test(u.hostname)) return '';
			var parts = u.pathname.split('/').filter(Boolean), a = parts[0], b = parts[1];
			if (a && a.charAt(0) === '@' && a.length > 1) return decodeURIComponent(a.slice(1));
			if ((a === 'channel' || a === 'c' || a === 'user') && b) return b;
		} catch (e) { }
		return '';
	}

	function channelUrl(channel) {
		return /^UC[\w-]{22}$/.test(channel) ? 'https://www.youtube.com/channel/' + channel : 'https://www.youtube.com/@' + channel;
	}

	function parse(value) {
		value = String(value || '').trim();
		if (kit.isUrl(value)) {
			var url = kit.asUrl(value), handle = channelOf(url);
			return handle ? { url: url, username: handle } : { url: url };
		}
		if (/^[\w-]{11}$/.test(value)) return { videoId: value };
		var name = value.replace(/^@/, '');
		return { url: 'https://www.youtube.com/@' + encodeURIComponent(name) + '/live', username: name };
	}

	root.GDVPlatforms.register({
		id: 'youtube',
		support: 'tested',
		types: ['youtube', 'youtubeshorts'],
		input: { parse: parse },
		modes: ['website', 'api'],
		capabilities: {
			capture: { chat: true },
			send: { maxLength: 200 },
			signin: { website: true, api: true }
		},
		signin: {
			provider: 'google',
			ready: function (apps) { return !!(apps && apps.google && apps.google.clientId && apps.google.hasSecret); },
			// The channel signed in on the website session: { channelId, handle }, or null.
			account: function () { return kit.invoke('gdv:youtube-account'); },
			// A saved channel is the channel itself, never one broadcast. With a website sign-in the
			// channel is the signed-in one; without it, a saved broadcast gets its channel from the owner.
			bind: async function (source, account) {
				var signed = account ? (account.handle || account.channelId) : '';
				if (signed) {
					return source.username !== signed || source.videoId
						? { username: signed, videoId: '', url: account.handle ? 'https://www.youtube.com/@' + account.handle : 'https://www.youtube.com/channel/' + account.channelId }
						: null;
				}
				if (source.username) return null;
				var channel = channelOf(source.url || '');
				var video = channel ? '' : (source.videoId || (String(source.url || '').match(/[?&]v=([\w-]{11})/) || [])[1] || '');
				if (video && typeof root.resolveYouTubeChannelForVideo === 'function') {
					try { channel = await root.resolveYouTubeChannelForVideo(video); } catch (e) { }
				}
				if (!channel) return null;
				return video ? { username: channel, videoId: '', url: channelUrl(channel) } : { username: channel };
			},
			// The engine's owner flow opens the system browser and asks the interface to pick a channel.
			// The sign-in goes to this source; the flow restarts it when it runs.
			startApi: async function (source) {
				if (typeof root.startYouTubeOwnerGroupFlow !== 'function') return { ok: false, code: 'unavailable' };
				try {
					var record = await root.startYouTubeOwnerGroupFlow(source.target === 'youtubeshorts' ? 'youtubeshorts' : 'youtube', null, source.id);
					return { ok: true, signedIn: !!record, account: record ? (record.channelTitle || record.username || '') : '' };
				} catch (e) {
					return { ok: false, code: 'failed' };
				}
			}
		}
	});
})(typeof window !== 'undefined' ? window : this);
