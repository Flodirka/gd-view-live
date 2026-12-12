(function (root) {
	'use strict';

	function legacyReference(url) {
		var match = /^media\/(asset_[0-9a-f]{32})$/i.exec(url || '');
		return match ? { id: match[1] } : null;
	}

	function legacyVisual(visual) {
		if (!visual || typeof visual !== 'object') return {};
		if (visual.canvas) visual.canvas.bgImage = legacyReference(visual.canvas.bgImage);
		if (visual.images) ['boxes', 'frames', 'portraits'].forEach(function (key) {
			var set = visual.images[key];
			if (!Array.isArray(set)) return;
			visual.images[key] = set.filter(Boolean).map(function (item) {
				return { media: legacyReference(item.url), platform: item.platform };
			});
		});
		return visual;
	}

	function start(container, legacy) {
		var params = new URLSearchParams(root.location.search);
		var room = params.get('session') || (legacy ? params.get('s') || params.get('id') : '') || '';
		var widget = params.get('widget') || '';
		var settingsUrl = !legacy && /^[A-Za-z0-9_-]{1,64}$/.test(widget) ? 'settings/' + widget : '';
		var visual = {};
		if (legacy && params.has('gdvvisual')) {
			try { visual = legacyVisual(JSON.parse(decodeURIComponent(atob(params.get('gdvvisual'))))); } catch (error) {}
		}
		var layout = root.GDVRender.layout(legacy ? 'chat' : params.get('layout') || 'chat');
		if (!layout) return;
		var overlay = layout.create(container, visual);
		var pending = 0;

		function refresh() {
			if (!settingsUrl) return;
			var version = ++pending;
			fetch(settingsUrl).then(function (response) {
				if (response.status === 404) return {};
				return response.ok ? response.json() : null;
			}).then(function (settings) {
				if (version === pending && settings) overlay.setVisual(settings);
			}).catch(function () {});
		}

		function receive(data) {
			if (!data || typeof data !== 'object') return;
			if (data.event === 'overlay_settings_changed') {
				if (data.widget_id === widget || data.widget_id === null) refresh();
				return;
			}
			if (data.overlayNinja && typeof data.overlayNinja === 'object') data = data.overlayNinja;
			overlay.add(data);
		}

		if (root.parent !== root) {
			root.addEventListener('message', function (event) {
				if (event.source !== root.parent || !event.data) return;
				if (event.data.gdvPreview !== undefined) receive(event.data.gdvPreview);
				if (legacy && event.data.gdvVisual) overlay.setVisual(legacyVisual(event.data.gdvVisual));
			});
		}

		var retry = 1;
		function connect() {
			if (!room) return;
			var socket = new WebSocket(root.SocialStreamLocalServer.getWebSocketUrl(params));
			socket.onopen = function () {
				retry = 1;
				socket.send(JSON.stringify({ join: room, out: 3, in: 4 }));
				// A change before the first join or during a disconnect has no frame.
				refresh();
			};
			socket.onmessage = function (event) {
				try { receive(JSON.parse(event.data)); } catch (error) {}
			};
			socket.onclose = function () { setTimeout(connect, Math.min(10000, 100 * retry++)); };
			socket.onerror = function () { socket.close(); };
		}
		refresh();
		connect();
	}

	root.GDVOverlayPage = { start: start };
})(window);
