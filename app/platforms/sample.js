// Sample adapter for source runs (T140 acceptance): chat capture only, no look entry and no code
// elsewhere. It must show up in Setup and work with chat, filters and overlays. Never packed.
(function (root) {
	'use strict';

	root.GDVPlatforms.register({
		id: 'sample',
		target: 'other',
		support: 'limited',
		input: { parse: root.GDVPlatformKit.input.url },
		capabilities: { capture: { chat: true } }
	});
})(typeof window !== 'undefined' ? window : this);
