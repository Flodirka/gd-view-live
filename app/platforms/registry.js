// GD View Live platform adapter registry (docs/PLATFORMS.md).
// A function asks the registry what a platform supports; it never compares platform names.
// Adapters hold working code and facts only; colors, icons and texts live in the interface.
(function (root) {
	'use strict';

	var adapters = [], byId = {}, byTarget = {}, byType = {};

	function register(adapter) {
		if (!adapter || !adapter.id || byId[adapter.id]) throw new Error('A platform adapter needs a unique id: ' + (adapter && adapter.id));
		adapter.target = adapter.target || adapter.id;
		adapter.types = adapter.types || [adapter.id];
		adapter.modes = adapter.modes || ['website'];
		adapter.capabilities = adapter.capabilities || {};
		adapter.support = adapter.support || 'limited';
		adapters.push(adapter);
		byId[adapter.id] = adapter;
		// An engine target is owned by the adapter with the same id, else by the first adapter that uses it.
		if (adapter.id === adapter.target || !byTarget[adapter.target]) byTarget[adapter.target] = adapter;
		for (var i = 0; i < adapter.types.length; i++) {
			var type = adapter.types[i];
			if (!byType[type]) byType[type] = adapter;
		}
		return adapter;
	}

	function key(value) { return String(value || '').toLowerCase(); }

	// The adapter of a saved source: by its engine target, then by a payload type the engine also uses as a target.
	function forTarget(target) { return byTarget[key(target)] || byType[key(target)] || null; }

	// The adapter that owns a payload `type`.
	function forType(type) { return byType[key(type)] || null; }

	// can('twitch', 'send'), can(id, 'signin.api'): true when the adapter declares the capability.
	function can(id, path) {
		var value = byId[id] && byId[id].capabilities, parts = String(path || '').split('.');
		for (var i = 0; i < parts.length && value != null; i++) value = value[parts[i]];
		return Array.isArray(value) ? value.length > 0 : !!value;
	}

	root.GDVPlatforms = {
		register: register,
		list: function () { return adapters.slice(); },
		get: function (id) { return byId[id] || null; },
		forTarget: forTarget,
		forType: forType,
		can: can
	};
})(typeof window !== 'undefined' ? window : this);
