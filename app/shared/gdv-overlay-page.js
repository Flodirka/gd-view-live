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

	function isObject(value) {
		return value !== null && typeof value === 'object' && !Array.isArray(value);
	}

	// Shared by every layout: group shapes and filters. A layout adds its own checks in validate().
	function validSettings(settings, layout) {
		if (!isObject(settings)) return false;
		var fields = root.GDVOverlaySchema.fields;
		if (Object.keys(fields).some(function (group) {
			return group !== 'root' && group in settings && !isObject(settings[group]);
		})) return false;
		if (layout.validate && !layout.validate(settings)) return false;
		var filters = settings.filters || {};
		return Object.keys(fields.filters).every(function (key) {
			if (!(key in filters)) return true;
			var value = filters[key], type = fields.filters[key][0];
			if (type === 'list') return Array.isArray(value) && value.every(function (entry) { return typeof entry === 'string'; });
			if (type === 'number') return Number.isFinite(value) && value >= fields.filters[key][2];
			return typeof value === type;
		});
	}

	function start(container, legacy) {
		var params = new URLSearchParams(root.location.search);
		var room = params.get('session') || (legacy ? params.get('s') || params.get('id') : '') || '';
		var widget = params.get('widget') || '';
		var scoped = !legacy && params.has('widget');
		var settingsUrl = scoped && /^[A-Za-z0-9_-]{1,64}$/.test(widget) ? 'settings/' + widget : '';
		var visual = {};
		if (legacy && params.has('gdvvisual')) {
			try { visual = legacyVisual(JSON.parse(decodeURIComponent(atob(params.get('gdvvisual'))))); } catch (error) {}
		}
		var layout = root.GDVRender.layout(legacy ? 'chat' : params.get('layout') || 'chat');
		if (!layout) return;
		var overlay = layout.create(container, visual);
		var pending = 0;
		var ready = !scoped;
		var hasSettings = false;
		var pendingMessages = settingsUrl ? [] : null;
		var pendingLimit = layout.pendingLimit || 100;

		// Failed settings leave the safe state: nothing drawn, no buffered messages.
		function suspend(version) {
			if (version !== pending) return;
			pendingMessages = null;
			hasSettings = false;
			overlay.clear();
		}

		// Retries until the settings arrive or a newer refresh replaces this one,
		// for example while the core restarts and its overlay server is not up yet.
		function load(version, delay) {
			function retry() {
				suspend(version);
				setTimeout(function () {
					if (version === pending) load(version, Math.min(10000, delay * 2));
				}, delay);
			}
			fetch(settingsUrl).then(function (response) {
				return response.ok ? response.json() : null;
			}).then(function (settings) {
				if (version !== pending) return;
				if (!validSettings(settings, layout)) { retry(); return; }
				overlay.setVisual(settings);
				if (pendingMessages) pendingMessages.forEach(function (message) { overlay.add(message); });
				pendingMessages = null;
				hasSettings = true;
				ready = true;
			}).catch(function () { if (version === pending) retry(); });
		}

		function refresh() {
			if (!settingsUrl) return;
			var version = ++pending;
			// A superseded request may have hidden messages or removed the widget.
			if (ready || pendingMessages) pendingMessages = [];
			ready = false;
			load(version, 250);
		}

		function receive(data) {
			if (!data || typeof data !== 'object') return;
			if (data.overlay_settings_changed) {
				var changed = data.overlay_settings_changed.widget_id;
				if (changed === widget || changed === null) refresh();
				return;
			}
			if (data.overlayNinja && typeof data.overlayNinja === 'object') data = data.overlayNinja;
			if (ready) overlay.add(data);
			// During refresh, keep only messages that pass the last known filters.
			else if (pendingMessages && (hasSettings ? overlay.accepts(data) : !layout.buffers || layout.buffers(data))) {
				pendingMessages.push(data);
				if (pendingMessages.length > pendingLimit) pendingMessages.shift();
			}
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
				var join = { join: room, out: 3, in: 4 };
				if (settingsUrl && root.parent === root) join.widget = widget;
				socket.send(JSON.stringify(join));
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
