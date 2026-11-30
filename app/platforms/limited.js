// Limited adapters: platforms not verified in GD View Live yet (docs/PLATFORMS.md, Support levels).
// They run on the inherited capture scripts and the inherited relay send. A platform task moves its
// row into its own adapter file, tests it live and sets support to 'tested'.
(function (root) {
	'use strict';

	var kit = root.GDVPlatformKit;

	// [id, engine target, input, payload types, send length limit]. Order is the Setup order.
	var rows = [
		['kick', 'kick', 'handle', null, 500],
		['tiktok', 'tiktok', 'handle', null, 150],
		['facebook', 'facebook', 'url'],
		['discord', 'other', 'url'],
		['trovo', 'other', 'url'],
		['other', 'other', 'url'],
		['instagramlive', 'instagramlive', 'handle', ['instagramlive', 'instagram']],
		['x', 'x', 'url'],
		['rumble', 'rumble', 'url'],
		['vklive', 'other', 'url'],
		['bilibili', 'other', 'url', ['bilibili', 'bilibilicom', 'bilibilitv']],
		['zoom', 'zoom', 'url'],
		['teams', 'other', 'url'],
		['telegram', 'other', 'url'],
		['steam', 'other', 'url'],
		['linkedinlive', 'other', 'url'],
		['dlive', 'other', 'url'],
		['owncast', 'other', 'url'],
		['altstream', 'other', 'url'],
		['meet', 'other', 'url'],
		['slack', 'other', 'url'],
		['whatsapp', 'other', 'url'],
		['irc', 'other', 'url'],
		['webex', 'other', 'url'],
		['odysee', 'other', 'url'],
		['picarto', 'picarto', 'handle'],
		['chzzk', 'chzzk', 'handle'],
		['sooplive', 'sooplive', 'url'],
		['nimo', 'nimo', 'handle'],
		['restreamchat', 'other', 'url'],
		['amazonlive', 'other', 'url'],
		['crowdcast', 'other', 'url'],
		['vkvideo', 'other', 'url'],
		['niconico', 'other', 'url'],
		['patreon', 'other', 'url'],
		['ebaylive', 'other', 'url'],
		['whatnot', 'other', 'url'],
		['piczel', 'other', 'url'],
		['restream', 'other', 'url'],
		['ytshorts', 'other', 'url', []],
		['linkedin', 'other', 'url'],
		['mixcloud', 'other', 'url'],
		['parti', 'other', 'url'],
		['locals', 'other', 'url'],
		['arena', 'other', 'url'],
		['loco', 'other', 'url'],
		['bitchute', 'other', 'url'],
		['iglive', 'other', 'url', []],
		['favorited', 'other', 'url'],
		['beamstream', 'other', 'url']
	];

	rows.forEach(function (row) {
		root.GDVPlatforms.register({
			id: row[0],
			target: row[1],
			support: 'limited',
			types: row[3] || [row[0]],
			input: { parse: row[2] === 'handle' ? kit.input.handleOrUrl : kit.input.url },
			modes: ['website'],
			capabilities: {
				capture: { chat: true },
				send: row[4] ? { maxLength: row[4] } : {}
			}
		});
	});
})(typeof window !== 'undefined' ? window : this);
