// Shared parts for platform adapters (docs/PLATFORMS.md, Adapter kit).
// An adapter is mostly configuration of these parts plus the code only its platform needs.
(function (root) {
	'use strict';

	function isUrl(value) { return /^https?:\/\//i.test(value) || /^[\w-]+(\.[\w-]+)+\//.test(value); }
	function asUrl(value) { return /^https?:\/\//i.test(value) ? value : 'https://' + value; }

	// Input parsers: a typed channel → source fields, or an error code for the interface.
	var input = {
		handleOrUrl: function (value) {
			value = String(value || '').trim();
			return isUrl(value) ? { url: asUrl(value) } : { username: value.replace(/^@/, '') };
		},
		url: function (value) {
			value = String(value || '').trim();
			return isUrl(value) ? { url: asUrl(value) } : { error: 'input.need_url' };
		}
	};

	// One engine command through the Stream Deck bridge of app-core.js.
	async function engine(action, value) {
		var bridge = root.SSAppStreamDeckBridge;
		if (!bridge) return { ok: false, error: { code: 'engine.starting' } };
		try { return await bridge.handleCommand({ action: action, value: value }); }
		catch (e) { return { ok: false, error: { message: (e && e.message) || '' } }; }
	}

	// One main-process call; null when the channel fails.
	async function invoke(channel, arg) {
		try { return await root.require('electron').ipcRenderer.invoke(channel, arg); }
		catch (e) { return null; }
	}

	function wait(ms) { return new Promise(function (resolve) { setTimeout(resolve, ms); }); }

	function isLive(source) { return !!source && (source.status === 'active' || source.status === 'activating' || !!source.vid); }

	root.GDVPlatformKit = { isUrl: isUrl, asUrl: asUrl, input: input, engine: engine, invoke: invoke, wait: wait, isLive: isLive };
})(typeof window !== 'undefined' ? window : this);
