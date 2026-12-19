(function () {
	'use strict';

	// Shared appearance layer for every overlay page.
	// The app sends one payload (gdvvisual) built from the same style data the UI preview uses, so a
	// setting looks identical in the app preview and in the OBS browser source. Nothing here may add a
	// second box around a message: exactly one node per message carries the panel.

	function readVisual() {
		var params = new URLSearchParams(window.location.search);
		var raw = params.get('gdvvisual');
		if (!raw) return null;
		try {
			return JSON.parse(decodeURIComponent(atob(raw)));
		} catch (error) {
			console.warn('[GDV Visual] Invalid visual payload', error);
			return null;
		}
	}

	function css(value, fallback) {
		return String(value === undefined || value === null ? fallback : value).replace(/[;{}]/g, '');
	}

	function number(value, fallback) {
		var parsed = Number(value);
		return Number.isFinite(parsed) ? parsed : fallback;
	}

	function family(name) {
		return ({
			'Inter / system': 'Inter, system-ui, sans-serif',
			Serif: 'serif',
			Monospace: 'monospace',
			Georgia: 'Georgia, serif',
			'Trebuchet MS': 'Trebuchet MS, sans-serif'
		})[name] || 'sans-serif';
	}

	function hexWithAlpha(color, alpha) {
		var value = String(color || '').trim();
		var a = Math.max(0, Math.min(255, Math.round(alpha)));
		var short = /^#([0-9a-f]{3})$/i.exec(value);
		if (short) value = '#' + short[1].split('').map(function (c) { return c + c; }).join('');
		var long = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(value);
		if (!long) return value || 'transparent';
		if (long[2]) a = parseInt(long[2], 16);
		return '#' + long[1] + a.toString(16).padStart(2, '0');
	}

	function ensureStyle(id) {
		var style = document.getElementById(id);
		if (!style) {
			style = document.createElement('style');
			style.id = id;
			(document.head || document.documentElement).appendChild(style);
		}
		return style;
	}

	function isTransparent(style) {
		// The UI offers exactly two values: "bubble" (panel) and "transparent". Anything else,
		// including a missing value, keeps the panel so the overlay never silently loses it.
		var background = String(style.background === undefined || style.background === null ? 'bubble' : style.background).toLowerCase();
		return background === 'transparent' || background === 'none';
	}

	function applyVisual(payload) {
		if (!payload || typeof payload !== 'object') return;
		var style = payload.style || {};
		var type = payload.typography || {};
		var canvas = payload.canvas || {};
		var font = css(style.fontFamily || family(style.font), 'sans-serif');
		var foreground = css(style.foreground, '#faf1cc');
		var panel = css(style.panelColor, '#19141f');
		var border = css(style.borderColor, '#6e5940');
		var accent = css(style.accentColor, '#ee9a3a');
		var author = css(style.authorColor === 'Accent' ? accent : style.authorColor === 'Custom' ? type.customNameColor : (style.authorColor || foreground), foreground);
		var panelAlpha = number(style.panelAlpha, 90);
		// Mirror the app preview exactly (paint13): the message panel is drawn unless the UI
		// "Background" setting is "transparent". Nothing here is hardcoded - it is the same rule.
		var transparent = isTransparent(style);
		var radius = number(style.radius, 8);
		var borderWidth = number(style.borderWidth, 1);
		var padding = number(style.padding, 12);
		var paddingY = number(style.paddingY, padding);
		var spacing = number(style.spacing, 8);
		// Preview: panelColor + alpha(panelAlpha * 2.55) - identical encoding.
		var panelBg = transparent ? 'transparent' : hexWithAlpha(panel, panelAlpha * 2.55);
		var borderCss = transparent ? '0' : borderWidth + 'px solid ' + border;
		var shadow = transparent ? 'none' : (style.shadow === 'Glow' ? '0 0 14px ' + hexWithAlpha(accent, 0x77) : style.shadow === 'Soft' ? '0 3px 12px #0005' : 'none');
		var fontSize = number(payload.size, 18);
		var nameWeight = number(type.nameWeight, 650);
		var isChat = /^Chat overlay$/i.test(String(payload.widget || ''));

		// chatRow = one whole message line (layout container).
		// panelNode = the node dock.html actually marks with .bubble (see dock.html ~13224: the class
		// goes on .hl-message, never on .highlight-chat). Targeting the row was why OBS showed text only.
		var chatRow = '#output > .highlight-chat';
		var panelNode = isChat
			? '#output > .highlight-chat > .hl-message.bubble, #output > .highlight-chat > .hl-rightside.bubble, #output > .highlight-chat > .hl-rightside > .hl-message.bubble'
			: '#output > .highlighted-comment';
		var lines = [];

		lines.push(':root{--font-color:' + foreground + ';--font-color-name:' + author + ';--comment-color:' + foreground +
			';--author-color:' + author + ';--comment-bg-color:' + panel + ';--comment-border-radius:' + radius + 'px' +
			';--comment-font-size:' + fontSize + 'px;--font-family:' + font + ';--v13-accent:' + accent +
			';--v13-gap:' + spacing + 'px;--panel-color:' + panel + ';--border-color:' + border + ';--accent-color:' + accent +
			';--bgcolor-bubble:' + panelBg + ';--bgcolor-bubble-odd:' + panelBg +
			// dock.html paints these per row (alternating / compact rows); left alone they stack a second box.
			';--highlight-base:transparent;--highlight-base2:transparent;--highlight-compact:transparent;--highlight-compact2:transparent' +
			';--member-bgcolor:transparent;--member-bgcolor-odd:transparent}');

		// Typography for every message node. Backgrounds are cleared only on nodes that are not the
		// panel, so the .bubble node keeps the box drawn below.
		lines.push(chatRow + ', ' + chatRow + ' .hl-content, ' + chatRow + ' > .hl-message:not(.bubble), ' + chatRow + ' > .hl-rightside:not(.bubble), ' + chatRow + ' > .hl-rightside > .hl-message:not(.bubble), #output > .highlighted-comment, #output > .highlighted-comment .hl-message{' +
			'font-family:' + font + '!important;color:' + foreground + '!important;background:transparent!important;background-color:transparent!important;border:0!important;' +
			'font-size:' + fontSize + 'px!important;font-weight:' + number(type.fontWeight, 400) + '!important;' +
			'-webkit-text-stroke:' + number(type.strokeWidth, 0) + 'px ' + css(type.strokeColor, '#110e16') + '!important}');
		// Colour/typography on the panel node too, but never its background.
		lines.push(chatRow + ' .hl-message.bubble, ' + chatRow + ' .hl-rightside.bubble{' +
			'font-family:' + font + '!important;color:' + foreground + '!important;font-size:' + fontSize + 'px!important;' +
			'font-weight:' + number(type.fontWeight, 400) + '!important;-webkit-text-stroke:' + number(type.strokeWidth, 0) + 'px ' + css(type.strokeColor, '#110e16') + '!important}');

		// Every other row variant dock.html paints must be cleared, otherwise a row shows the bubble plus
		// a second panel (alternating rows, compact rows, members, hover glow).
		lines.push(chatRow + '.odd, ' + chatRow + '.compactmode, ' + chatRow + '.odd.compactmode, ' + chatRow + '.member, ' + chatRow + '.member.odd{' +
			'background:transparent!important;background-color:transparent!important;box-shadow:none!important}');
		lines.push(chatRow + ':hover{box-shadow:none!important}');

		// The single panel per message. For chat, that is the .bubble node dock.html marks up.
		if (isChat) {
			lines.push(panelNode + '{display:inline-block;max-width:100%;box-sizing:border-box;' +
				'background:' + panelBg + '!important;background-color:' + panelBg + '!important;border:' + borderCss + '!important;border-radius:' + radius + 'px!important;' +
				'padding:' + paddingY + 'px ' + padding + 'px!important;margin-bottom:' + spacing + 'px!important;box-shadow:' + shadow + '!important}');
		} else {
			lines.push(panelNode + '{background:' + panelBg + '!important;background-color:' + panelBg + '!important;border:' + borderCss + '!important;border-radius:' + radius + 'px!important;' +
				'padding:' + paddingY + 'px ' + padding + 'px!important;margin-bottom:' + spacing + 'px!important;box-shadow:' + shadow + '!important}');
			lines.push('#output > .highlighted-comment .hl-message, #output > .highlighted-comment .hl-content{background:transparent!important;background-color:transparent!important;border:0!important;padding:0!important}');
		}

		var nameSelector = chatRow + ' .hl-name, ' + chatRow + ' .name, ' + chatRow + ' .author, #output > .highlighted-comment .hl-name, #output > .highlighted-comment #author-name';
		lines.push(nameSelector + '{color:' + author + '!important;font-weight:' + nameWeight + '!important}');
		if (number(type.sidePadding, 0) > 0) {
			lines.push('#output{padding-left:' + number(type.sidePadding, 0) + 'px!important;padding-right:' + number(type.sidePadding, 0) + 'px!important}');
		}
		if (number(canvas.opacity, 100) < 100) lines.push('#output{opacity:' + number(canvas.opacity, 100) / 100 + '!important}');

		// Canvas background lives in its own layer so the message panel stays independent. No background
		// image and transparent canvas means the OBS source is fully transparent.
		if (canvas.bgImage || number(canvas.bgOpacity, 0) > 0) {
			var layers = [];
			if (canvas.bgImage) {
				layers.push('url("' + String(canvas.bgImage).replace(/["()\\]/g, '') + '")');
			}
			if (number(canvas.bgOpacity, 0) > 0) {
				layers.push('linear-gradient(rgba(0,0,0,' + number(canvas.bgOpacity, 0) / 100 + '),rgba(0,0,0,' + number(canvas.bgOpacity, 0) / 100 + '))');
			}
			var fit = String(canvas.bgFit || 'Cover').toLowerCase();
			lines.push('html,body{background:transparent!important}body::before{content:"";position:fixed;inset:0;z-index:-1;pointer-events:none;' +
				'background-image:' + layers.join(',') + ';background-size:' + (fit === 'tile' ? 'auto' : fit === 'stretch' ? '100% 100%' : fit === 'contain' ? 'contain' : 'cover') +
				';background-position:' + String(canvas.bgPosition || 'Center').toLowerCase() + ';background-repeat:' + (fit === 'tile' ? 'repeat' : 'no-repeat') +
				';opacity:' + number(canvas.bgImageOpacity, 100) / 100 + '}');
		} else {
			lines.push('html,body{background:transparent!important}');
		}

		if (payload.preset === 'Minimal') lines.push(panelNode + '{background:transparent!important;border:0!important;padding:2px!important}');
		if (payload.preset === 'Boxed') lines.push(panelNode + '{border-radius:0!important}');
		if (payload.customCss) lines.push(String(payload.customCss).replace(/<\/style/gi, '<\\/style'));

		var node = ensureStyle('gdv-visual-style');
		node.textContent = lines.join('\n');
		document.documentElement.setAttribute('data-gdv-visual', '1');
	}

	var payload = readVisual();
	if (payload) {
		if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', function () { applyVisual(payload); });
		else applyVisual(payload);
	}
})();
