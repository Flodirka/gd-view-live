// GD View Live platform look: display name, colors, icon and channel field hint per platform adapter id.
// Presentation data only (docs/PLATFORMS.md, Layers). The app window and the overlays read it; adapters never do.
(function (root) {
	'use strict';

	var GRAY = '#c9bd9a';
	// The neutral icon for a platform without its own (overlays; the app window uses its Globe icon).
	var NEUTRAL_ICON = '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" fill="none" stroke="currentColor" stroke-width="2"/>';

	var looks = Object.create(null), byName = Object.create(null), aliases = Object.create(null);
	Object.keys(root.GDVPlatformCatalog).forEach(function (id) {
		var row = root.GDVPlatformCatalog[id];
		looks[id] = { id: id, name: row.name, color: row.color, hint: row.hint, light: row.light || '', example: row.example || '',
			svg: row.path ? '<path d="' + row.path + '"/>' : '' };
		byName[row.name] = looks[id];
		(row.aliases || []).forEach(function (key) { aliases[key] = looks[id]; });
	});

	// The look of an adapter id, a payload type or a stored display name; null when none matches.
	function get(key) {
		var k = String(key || '');
		return looks[k] || aliases[k.toLowerCase()] || looks[k.toLowerCase()] || byName[k] || null;
	}

	// A display name for any key: its look name, else the key with a capital first letter.
	function nameOf(key) {
		var look = get(key), k = String(key || '');
		return look ? look.name : k.charAt(0).toUpperCase() + k.slice(1);
	}

	root.GDVPlatformLook = { get: get, byId: function (id) { return looks[id] || null; }, nameOf: nameOf, neutral: { color: GRAY, svg: NEUTRAL_ICON } };
})(typeof window !== 'undefined' ? window : this);
