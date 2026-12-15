// GD View Live platform look: display name, colors, icon and channel field hint per platform adapter id.
// Presentation data only (docs/PLATFORMS.md, Layers). The app window and the overlays read it; adapters never do.
(function (root) {
	'use strict';

	var GRAY = '#c9bd9a';
	var ICONS = {
		twitch: '<path d="M4 2h18v13l-6 6h-5l-3 3v-3H4V2zm2 2v15h4v2l2-2h4l4-4V4H6zm4 3h2v7h-2zm5 0h2v7h-2z"/>',
		youtube: '<path d="M22 7s-.2-2-2-2.5C18 4 12 4 12 4S6 4 4 4.5C2.2 5 2 7 2 7s-.5 2-.5 5S2 17 2 17s.2 2 2 2.5c2 .5 8 .5 8 .5s6 0 8-.5c1.8-.5 2-2.5 2-2.5s.5-2 .5-5S22 7 22 7zM10 8l6 4-6 4z"/>',
		kick: '<path d="M3 3h7v7h2V8h2V5h3V3h5v6h-3v3h-3v1h3v3h3v5h-7v-3h-3v-3h-2v6H3z"/>',
		tiktok: '<path d="M15 2h3c0 3 2 5 5 5v4a9 9 0 0 1-5-2v8a6 6 0 1 1-6-6v4a2 2 0 1 0 2 2V2z"/>',
		facebook: '<path d="M14 22v-9h3l1-4h-4V7c0-1 .4-2 2-2h2V2h-4c-4 0-5 2-5 5v2H6v4h3v9z"/>',
		discord: '<path d="M5 5a18 18 0 0 1 5-2l.5 2h3L14 3a18 18 0 0 1 5 2c2 4 3 8 2 12a20 20 0 0 1-5 3l-1-2c2-.5 3-1 4-2-4 2-10 2-14 0 1 1 2 1.5 4 2l-1 2a20 20 0 0 1-5-3c-1-4 0-8 2-12zm3 6a2 2 0 1 0 0 4 2 2 0 0 0 0-4zm8 0a2 2 0 1 0 0 4 2 2 0 0 0 0-4z"/>'
	};
	// The neutral icon for a platform without its own (overlays; the app window uses its Globe icon).
	var NEUTRAL_ICON = '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" fill="none" stroke="currentColor" stroke-width="2"/>';

	// id: [name, dark-theme color, field hint, light-theme color, field example]
	var TABLE = {
		twitch: ['Twitch', '#a970ff', 'Channel name', '#7135ac', 'yourchannel'],
		youtube: ['YouTube', '#ff4444', 'Channel or live stream URL', '#ae2525'],
		kick: ['Kick', '#53d62c', 'Channel name', '#276b15', 'yourchannel'],
		tiktok: ['TikTok', '#ee8389', 'Channel name or live URL'],
		facebook: ['Facebook Live', '#6e8bef', 'Live stream URL'],
		discord: ['Discord', '#8a94ee', 'Channel URL or ID', '#5057a6'],
		trovo: ['Trovo', '#3fa37a', 'Channel name'],
		other: ['Custom URL', GRAY, 'Chat URL'],
		instagramlive: ['Instagram', GRAY, 'Live URL'],
		x: ['X', GRAY, 'Live URL'],
		rumble: ['Rumble', GRAY, 'Channel or live URL'],
		vklive: ['VK Live', GRAY, 'Channel URL'],
		bilibili: ['Bilibili', GRAY, 'Live URL'],
		zoom: ['Zoom', GRAY, 'Meeting URL'],
		teams: ['Teams', GRAY, 'Meeting URL'],
		telegram: ['Telegram', GRAY, 'Chat URL'],
		steam: ['Steam', GRAY, 'Broadcast URL'],
		linkedinlive: ['LinkedIn Live', GRAY, 'Live URL'],
		dlive: ['DLive', GRAY, 'Channel URL'],
		owncast: ['Owncast', GRAY, 'Instance URL'],
		altstream: ['Altstream', GRAY, 'Channel URL'],
		meet: ['Google Meet', GRAY, 'Meeting URL'],
		slack: ['Slack', GRAY, 'Channel URL'],
		whatsapp: ['WhatsApp', GRAY, 'Chat URL'],
		irc: ['IRC', GRAY, 'Channel URL'],
		webex: ['Webex', GRAY, 'Meeting URL'],
		odysee: ['Odysee', GRAY, 'Live URL'],
		picarto: ['Picarto', GRAY, 'Channel URL'],
		chzzk: ['CHZZK', GRAY, 'Channel URL'],
		sooplive: ['SOOP', GRAY, 'Live URL'],
		nimo: ['Nimo TV', GRAY, 'Live URL'],
		restreamchat: ['Restream Chat', GRAY, 'Chat URL'],
		amazonlive: ['Amazon Live', GRAY, 'Live URL'],
		crowdcast: ['Crowdcast', GRAY, 'Event URL'],
		vkvideo: ['VK Video', GRAY, 'Channel or live stream URL'],
		niconico: ['NicoNico', GRAY, 'Channel or live stream URL'],
		patreon: ['Patreon', GRAY, 'Channel or live stream URL'],
		ebaylive: ['eBay Live', GRAY, 'Channel or live stream URL'],
		whatnot: ['Whatnot', GRAY, 'Channel or live stream URL'],
		piczel: ['Piczel', GRAY, 'Channel or live stream URL'],
		restream: ['Restream', GRAY, 'Channel or live stream URL'],
		ytshorts: ['YouTube Shorts', GRAY, 'Channel or live stream URL'],
		linkedin: ['LinkedIn', GRAY, 'Channel or live stream URL'],
		mixcloud: ['Mixcloud', GRAY, 'Channel or live stream URL'],
		parti: ['Parti', GRAY, 'Channel or live stream URL'],
		locals: ['Locals', GRAY, 'Channel or live stream URL'],
		arena: ['Arena', GRAY, 'Channel or live stream URL'],
		loco: ['Loco', GRAY, 'Channel or live stream URL'],
		bitchute: ['Bitchute', GRAY, 'Channel or live stream URL'],
		iglive: ['Instagram Live', GRAY, 'Channel or live stream URL'],
		favorited: ['Favorited', GRAY, 'Channel or live stream URL'],
		beamstream: ['Beamstream', GRAY, 'Channel or live stream URL']
	};
	// Payload types that draw with another platform's look. Overlays get only the payload type.
	var TYPE_LOOK = { youtubeshorts: 'youtube', instagram: 'instagramlive', bilibilicom: 'bilibili', bilibilitv: 'bilibili' };

	var looks = Object.create(null), byName = Object.create(null);
	Object.keys(TABLE).forEach(function (id) {
		var t = TABLE[id];
		looks[id] = { id: id, name: t[0], color: t[1], hint: t[2], light: t[3] || '', example: t[4] || '', svg: ICONS[id] || '' };
		byName[t[0]] = looks[id];
	});

	// The look of an adapter id, a payload type or a stored display name; null when none matches.
	function get(key) {
		var k = String(key || '');
		return looks[k] || looks[Object.prototype.hasOwnProperty.call(TYPE_LOOK, k.toLowerCase()) ? TYPE_LOOK[k.toLowerCase()] : ''] || looks[k.toLowerCase()] || byName[k] || null;
	}

	// A display name for any key: its look name, else the key with a capital first letter.
	function nameOf(key) {
		var look = get(key), k = String(key || '');
		return look ? look.name : k.charAt(0).toUpperCase() + k.slice(1);
	}

	root.GDVPlatformLook = { get: get, byId: function (id) { return looks[id] || null; }, nameOf: nameOf, neutral: { color: GRAY, svg: NEUTRAL_ICON } };
})(typeof window !== 'undefined' ? window : this);
