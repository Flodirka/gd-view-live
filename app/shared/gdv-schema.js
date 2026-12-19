(function (root) {
	'use strict';

	// Values use the same groups and keys in the editor and every layout.
	// This object is also read as JSON by the native editor at build time.
	var fields = {
		"root": {
			"size": ["number", 18, 10, 72], "customCss": ["string", ""], "platforms": ["platformColors", {}]
		},
		"style": {
			"font": ["string", "Inter / system"], "fontFamily": ["string", ""],
			"foreground": ["color", "#faf1cc"], "glowColor": ["color", "#ee9a3a"],
			"panelColor": ["color", "#19141f"], "panelAlpha": ["number", 90, 0, 100],
			"background": ["string", "bubble"], "borderWidth": ["number", 1, 0, 12], "borderColor": ["color", "#6e5940"],
			"shape": ["string", "Rounded"], "radius": ["number", 8, 0, 48], "padding": ["number", 12, 0, 40], "paddingY": ["number", 12, 0, 40],
			"spacing": ["number", 8, 0, 32], "shadow": ["string", "Soft"], "authorColor": ["string", "Platform"],
			"panelColor2": ["color", "#110e16"], "cut": ["number", 12, 0, 40], "tail": ["enum", "Left", ["Left", "Bottom"]],
			"paddingSides": ["boolean", false], "paddingTop": ["number", 12, 0, 40], "paddingRight": ["number", 12, 0, 40],
			"paddingBottom": ["number", 12, 0, 40], "paddingLeft": ["number", 12, 0, 40],
			"textCase": ["enum", "As typed", ["As typed", "Uppercase"]], "italic": ["boolean", false]
		},
		"parts": {
			"width": ["enum", "Fit text", ["Fit text", "Full width"]], "innerGap": ["number", 4, 0, 24],
			"showTime": ["boolean", false], "iconSize": ["number", 15, 8, 48], "iconStyle": ["enum", "Plain", ["Plain", "Badge"]],
			"iconLine": ["enum", "With name", ["With name", "Own line"]], "badgesLine": ["enum", "With name", ["With name", "Own line"]],
			"timeLine": ["enum", "With name", ["With name", "Own line"]], "iconAlign": ["enum", "Left", ["Left", "Center", "Right"]],
			"badgesAlign": ["enum", "Left", ["Left", "Center", "Right"]], "nameAlign": ["enum", "Left", ["Left", "Center", "Right"]],
			"timeAlign": ["enum", "Left", ["Left", "Center", "Right"]]
		},
		"nameText": {
			"font": ["string", ""], "size": ["number", 0, 0, 72],
			"textCase": ["enum", "As typed", ["As typed", "Uppercase"]], "italic": ["boolean", false]
		},
		"timeText": {
			"font": ["string", ""], "size": ["number", 13, 0, 72], "fontWeight": ["number", 400, 100, 900], "color": ["color", "#c9bd9a"],
			"textCase": ["enum", "As typed", ["As typed", "Uppercase"]], "italic": ["boolean", false]
		},
		"header": {
			"background": ["string", "transparent"], "panelColor": ["color", "#19141f"], "panelColor2": ["color", "#110e16"],
			"panelAlpha": ["number", 100, 0, 100], "borderWidth": ["number", 0, 0, 12], "borderColor": ["color", "#6e5940"],
			"shape": ["string", "Rectangle"], "radius": ["number", 6, 0, 48], "cut": ["number", 10, 0, 40], "tail": ["enum", "Left", ["Left", "Bottom"]],
			"padding": ["number", 0, 0, 40], "paddingY": ["number", 0, 0, 40], "paddingSides": ["boolean", false],
			"paddingTop": ["number", 0, 0, 40], "paddingRight": ["number", 0, 0, 40], "paddingBottom": ["number", 0, 0, 40], "paddingLeft": ["number", 0, 0, 40],
			"shadow": ["enum", "None", ["None", "Soft", "Glow"]], "glowColor": ["color", "#ee9a3a"]
		},
		"body": "header", "namePlate": "header", "timePlate": "header", "iconBadge": "header",
		"typography": {
			"fontWeight": ["number", 400, 100, 900], "nameWeight": ["number", 650, 100, 900],
			"nameColorMode": ["string", "Theme"], "customNameColor": ["color", "#faf1cc"],
			"strokeWidth": ["number", 0, 0, 6], "strokeColor": ["color", "#000000"],
			"textShadow": ["string", "Soft"], "sidePadding": ["number", 0, 0]
		},
		"canvas": {
			"canvasColor": ["color", "#000000"], "bgOpacity": ["number", 0, 0, 100], "opacity": ["number", 100, 0, 100],
			"bgImage": ["media", null], "bgFit": ["enum", "Cover", ["Cover", "Contain", "Stretch", "Tile", "Slice"]], "bgPosition": ["string", "Center"],
			"bgImageOpacity": ["number", 100, 0, 100], "bgSlice": ["string", "32"],
			"borderWidth": ["number", 0, 0, 12], "borderColor": ["color", "#6e5940"],
			"radius": ["number", 0, 0, 48], "padding": ["number", 4, 0, 40],
			"shadow": ["enum", "None", ["None", "Soft", "Glow"]], "glowColor": ["color", "#ee9a3a"],
			"frameImage": ["media", null], "frameSlice": ["string", "16"],
			"frameRepeat": ["enum", "Stretch", ["Stretch", "Repeat"]]
		},
		"chat": {
			"view": ["enum", "Cards", ["Cards", "Log"]], "alignment": ["string", "Bottom"], "scale": ["number", 100, 50, 200], "limit": ["number", 8, 1, 20],
			"showtime": ["number", 0, 0], "overflow": ["string", "Scroll"], "animation": ["string", "None"],
			"showPlatform": ["boolean", true], "showBadges": ["boolean", true], "showAuthor": ["boolean", true]
		},
		"log": {
			"lineSpacing": ["number", 2, 0, 16], "lineHeight": ["number", 140, 100, 200],
			"nameFormat": ["enum", "Brackets", ["Brackets", "Colon", "Plain"]], "nameColon": ["boolean", false]
		},
		"images": {
			"layout": ["string", "Line"], "boxes": ["mediaSet", []], "boxRule": ["string", "Off"], "boxFit": ["string", "Stretch"],
			"boxSlice": ["string", "32"], "boxScale": ["number", 100, 1], "frames": ["mediaSet", []], "frameRule": ["string", "Off"],
			"frameSlice": ["string", ""], "frameEdge": ["number", 16, 0], "frameRepeat": ["string", "Stretch"],
			"frameCenter": ["boolean", false], "portraits": ["mediaSet", []], "portraitRule": ["string", "Off"],
			"portraitSize": ["number", 72, 1], "portraitShape": ["string", "Square"], "portraitPlace": ["string", "Inside"]
		}
	};
	// A group written as the name of another group has the same fields: every part box shares one definition.
	Object.keys(fields).forEach(function (name) { if (typeof fields[name] === 'string') fields[name] = fields[fields[name]]; });
	var colorFields = { foreground: ['color', ''], nameColor: ['color', ''] };
	var fontFamilies = Object.assign(Object.create(null), {
		'Inter / system': 'Inter, system-ui, sans-serif', Serif: 'serif', Monospace: 'monospace',
		Georgia: 'Georgia, serif', 'Trebuchet MS': 'Trebuchet MS, sans-serif',
		Roboto: '"GDV Roboto", sans-serif', 'Courier Prime': '"GDV Courier Prime", monospace',
		Merriweather: '"GDV Merriweather", serif'
	});
	var fontFaces = Object.create(null);
	[
		['Roboto', 'roboto', ['latin', 'latin-ext', 'cyrillic', 'cyrillic-ext']],
		['Courier Prime', 'courier-prime', ['latin', 'latin-ext']],
		['Merriweather', 'merriweather', ['latin', 'latin-ext', 'cyrillic', 'cyrillic-ext']]
	].forEach(function (font) {
		var ranges = {
			latin: 'U+0000-00FF,U+0131,U+0152-0153,U+02BB-02BC,U+02C6,U+02DA,U+02DC,U+2000-206F,U+2074,U+20AC,U+2122,U+2191,U+2193,U+2212,U+2215,U+FEFF,U+FFFD',
			'latin-ext': 'U+0100-02BA,U+02BD-02C5,U+02C7-02CC,U+02CE-02D7,U+02DD-02FF,U+1E00-1EFF',
			cyrillic: 'U+0301,U+0400-045F,U+0490-0491,U+04B0-04B1,U+2116',
			'cyrillic-ext': 'U+0460-052F,U+1C80-1C8A,U+20B4,U+2DE0-2DFF,U+A640-A69F,U+FE2E-FE2F'
		};
		fontFaces[font[0]] = [400, 700].flatMap(function (weight) {
			return font[2].map(function (subset) {
				var url = './thirdparty/fonts/' + font[1] + '-' + weight + '-' + subset + '.woff2';
				return '@font-face{font-family:"GDV ' + font[0] + '";font-weight:' + weight +
					';src:url("' + url + '") format("woff2");unicode-range:' + ranges[subset] + '}';
			});
		}).join('\n');
	});

	function mediaReference(value) {
		return value && typeof value.id === 'string' && /^asset_[a-fA-F0-9]{32}$/.test(value.id) ? { id: value.id } : null;
	}

	function mediaUrl(value) {
		var media = mediaReference(value);
		return media ? 'media/' + media.id : '';
	}

	function platformId(value, fallback) {
		if (typeof value !== 'string' || !value) return fallback;
		if (value === 'Any') return '*';
		var look = root.GDVPlatformLook.get(value);
		return look ? look.id : value;
	}

	function read(field, value) {
		var type = field[0], fallback = field[1];
		if (value == null) return fallback;
		switch (type) {
		case 'number':
			var number = Number(value);
			return isFinite(number) ? Math.min(field[3] === undefined ? Infinity : field[3], Math.max(field[2], number)) : fallback;
		case 'enum':
			return field[2].indexOf(value) !== -1 ? value : fallback;
		case 'platformId':
			return platformId(value, fallback);
		case 'platformColors':
			var result = Object.create(null);
			if (typeof value !== 'object' || Array.isArray(value)) return result;
			Object.keys(value).forEach(function (id) {
				result[id] = group({ nameColor: colorFields.nameColor, textColor: colorFields.foreground }, value[id]);
			});
			return result;
		case 'list':
			if (!Array.isArray(value)) return fallback;
			return value.filter(function (item) { return typeof item === 'string'; })
				.map(function (item) { return item.trim().toLowerCase(); })
				.filter(Boolean);
		case 'media':
			return mediaReference(value);
		case 'mediaSet':
			return Array.isArray(value) ? value.filter(Boolean).flatMap(function (item) {
				var media = mediaReference(item.media || item);
				return media ? [{ media: media, platform: platformId(item.platform, '*') }] : [];
			}) : fallback;
		case 'color':
			if (typeof value !== 'string') return fallback;
			if (/^#[0-9a-f]{6}$/i.test(value)) return value;
			if (/^#[0-9a-f]{3}$/i.test(value)) return value.replace(/[0-9a-f]/gi, function (channel) { return channel + channel; });
			return fallback;
		default:
			return typeof value === type ? value : fallback;
		}
	}

	function group(schema, values) {
		var result = {};
		Object.keys(schema).forEach(function (key) { result[key] = read(schema[key], (values || {})[key]); });
		return result;
	}

	function normalize(values) {
		values = values || {};
		var visual = group(fields.root, values);
		Object.keys(fields).filter(function (name) { return name !== 'root'; }).forEach(function (name) {
			visual[name] = group(fields[name], values[name]);
		});
		if (!visual.style.fontFamily) visual.style.fontFamily = fontFamilies[visual.style.font] || fontFamilies[fields.style.font[1]];
		// Brackets is the Log default; a card shows the plain name until the format is set.
		if (!(values.log && values.log.nameFormat) && visual.chat.view !== 'Log') visual.log.nameFormat = 'Plain';
		visual.messageStyles = {};
		['message', 'event', 'bot', 'command'].forEach(function (kind) {
			visual.messageStyles[kind] = group(colorFields, (values.messageStyles || {})[kind]);
		});
		return visual;
	}

	function family(font) { return fontFamilies[font] || ''; }

	root.GDVOverlaySchema = { fields: fields, fontFaces: fontFaces, family: family, normalize: normalize, mediaUrl: mediaUrl };
})(window);
