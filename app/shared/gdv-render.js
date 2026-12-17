// Shared drawing for GD View Live overlay layouts.
(function (root) {
	'use strict';

	// Platform names, colors and icons come from shared/platform-look.js, loaded before this file.
	var LOOK = root.GDVPlatformLook;

	function lookOf(visual, payload) {
		var type = String(payload.type || '').toLowerCase();
		var adapter = typeof payload.adapter === 'string' && payload.adapter;
		var look = adapter ? LOOK.byId(adapter) : LOOK.get(type);
		var id = adapter || (look ? look.id : type);
		var own = visual.platforms[id] || {}, any = visual.platforms['*'] || {};
		var color = look ? look.color : LOOK.neutral.color;
		return {
			id: id, name: look ? look.name : '', color: color, svg: (look && look.svg) || LOOK.neutral.svg,
			nameColor: own.nameColor || any.nameColor || color,
			textColor: own.textColor || any.textColor || visual.style.foreground
		};
	}
	function alphaHex(alpha) { var v = Math.max(0, Math.min(255, Math.round(alpha * 2.55))).toString(16); return v.length < 2 ? '0' + v : v; }

	var layouts = Object.create(null);
	var schema = root.GDVOverlaySchema;
	var mediaUrl = schema.mediaUrl;

	// Message HTML from the relay keeps text and emote images only.
	function cleanMessage(html) {
		var box = document.createElement('div');
		box.innerHTML = String(html || '');
		var out = document.createDocumentFragment();
		(function walk(node, target) {
			for (var i = 0; i < node.childNodes.length; i++) {
				var c = node.childNodes[i];
				if (c.nodeType === 3) target.appendChild(document.createTextNode(c.nodeValue));
				else if (c.nodeType === 1 && c.tagName === 'IMG' && /^(https?:|data:image\/)/i.test(c.getAttribute('src') || '')) {
					var img = document.createElement('img');
					img.src = c.getAttribute('src');
					img.alt = c.getAttribute('alt') || '';
					img.className = 'gdv-emote';
					target.appendChild(img);
				} else if (c.nodeType === 1 && !/^(SCRIPT|STYLE)$/.test(c.tagName)) walk(c, target);
			}
		})(box, out);
		return out;
	}

	function textOf(payload) {
		var box = document.createElement('div');
		box.innerHTML = String(payload.chatmessage || '');
		return (box.textContent || '').trim();
	}

	function isEvent(payload) { return !!(payload.event && payload.event !== 'message'); }
	function messageKind(payload) {
		if (isEvent(payload)) return 'event';
		if (payload.bot) return 'bot';
		return textOf(payload).charAt(0) === '!' ? 'command' : 'message';
	}

	// Filters from the editor: platform, content type, bots, commands, words, muted users, length.
	function passes(visual, payload, platform) {
		var chat = visual.chat, f = visual.filters;
		var text = textOf(payload), lower = text.toLowerCase(), user = String(payload.chatname || '').toLowerCase();
		if (chat.source && chat.source !== '*' && platform.id !== chat.source) return false;
		if (chat.content === 'Chat only' && isEvent(payload)) return false;
		if (chat.content === 'Alerts only' && !isEvent(payload)) return false;
		if (f.hideBots && payload.bot) return false;
		if (f.hideCommands && text.charAt(0) === '!') return false;
		if (f.muted.indexOf(user) !== -1) return false;
		if (f.words.some(function (w) { return lower.indexOf(w) !== -1; })) return false;
		return text.length >= f.minLength;
	}

	function outline(width, color) {
		var out = [], w = width;
		if (w <= 0) return '';
		for (var i = 0; i < 16; i++) {
			var a = i * Math.PI / 8;
			out.push((Math.cos(a) * w).toFixed(2) + 'px ' + (Math.sin(a) * w).toFixed(2) + 'px 0 ' + (color || '#000'));
		}
		return out.join(',') + ',';
	}

	function radius(st) {
		if (st.shape === 'Rectangle') return '0';
		if (st.shape === 'Pill') return '999px';
		return st.radius + 'px';
	}

	function shadow(kind, accent) {
		return kind === 'Glow' ? '0 0 14px ' + accent + '77' : kind === 'Soft' ? '0 3px 12px #0005' : 'none';
	}

	function css(visual) {
		var st = visual.style, ty = visual.typography, cv = visual.canvas, chat = visual.chat;
		var size = visual.size, images = visual.images, log = chat.view === 'Log';
		var panel = st.background === 'transparent' ? 'transparent' : st.panelColor + alphaHex(st.panelAlpha);
		var gap = st.padding;
		var inset = cv.shadow === 'None' ? 0 : 16;
		var lines = [
			'html,body{margin:0;background:transparent;overflow:hidden;height:100%}',
			'.gdv-chat-host{position:relative}',
			'.gdv-chat{position:absolute;top:' + inset + 'px;right:' + inset + 'px;bottom:' + inset + 'px;left:' + inset + 'px;isolation:isolate;box-sizing:border-box;overflow:hidden;border:' + cv.borderWidth + 'px solid ' + cv.borderColor + ';border-radius:' + cv.radius + 'px;box-shadow:' + shadow(cv.shadow, st.accentColor) + ';background:' + cv.canvasColor + alphaHex(cv.bgOpacity) + '}',
			'.gdv-viewport{box-sizing:border-box;height:100%;overflow:hidden;padding:' + cv.padding + 'px ' + ty.sidePadding + 'px}',
			'.gdv-list{box-sizing:border-box;min-height:100%;display:flex;flex-direction:column;justify-content:' + (chat.alignment === 'Top' ? 'flex-start' : 'flex-end') + ';zoom:' + (chat.scale / 100) + '}',
			'.gdv-bg{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;pointer-events:none}',
			'.gdv-list>*+*{margin-top:' + (log ? visual.log.lineSpacing : st.spacing) + 'px}',
			'.gdv-item{flex:none;display:flex;align-items:flex-start;max-width:100%}',
			'.gdv-item>.gdv-line{min-width:0;flex:0 1 auto}',
			'.gdv-item>.gdv-dialog{width:auto;flex:1 1 auto}',
			'.gdv-item>.gdv-portrait{width:' + images.portraitSize + 'px;height:' + images.portraitSize + 'px;margin-right:' + gap + 'px}',
			'.gdv-line,.gdv-log-line{position:relative;flex:none;display:block;box-sizing:border-box;width:fit-content;max-width:100%;overflow-wrap:anywhere;text-shadow:' + ((outline(ty.strokeWidth, ty.strokeColor) + (ty.textShadow === 'None' ? '' : '0 1px 3px #000')).replace(/,$/, '') || 'none') + ';font-size:' + size + 'px;opacity:' + cv.opacity / 100 +
				';font-family:' + st.fontFamily + ';font-weight:' + ty.fontWeight + ';color:' + st.foreground + '}',
			'.gdv-line{line-height:1.4;background:' + panel + ';border:' + st.borderWidth + 'px solid ' + st.borderColor + ';border-radius:' + radius(st) + ';padding:' + st.padding + 'px;box-shadow:' + shadow(st.shadow, st.accentColor) + '}',
			'.gdv-log-line{line-height:' + visual.log.lineHeight / 100 + '}',
			'.gdv-log-line>.gdv-portrait{height:1.2em;width:1.2em;vertical-align:middle;margin-right:6px}',
			// Speech bubble: a tail on the left edge, in the border color with the panel color inside.
			'.gdv-tail{margin-left:12px}',
			'.gdv-tail::before,.gdv-tail::after{content:"";position:absolute;top:14px;border-style:solid;border-color:transparent}',
			'.gdv-tail::before{left:' + (-12 - st.borderWidth) + 'px;border-width:8px 12px 8px 0;border-right-color:' + (st.borderWidth > 0 ? st.borderColor : panel) + '}',
			'.gdv-tail::after{left:-11px;border-width:' + Math.max(0, 8 - st.borderWidth) + 'px ' + Math.max(0, 12 - st.borderWidth) + 'px ' + Math.max(0, 8 - st.borderWidth) + 'px 0;margin-top:' + st.borderWidth + 'px;border-right-color:' + panel + '}',
			'.gdv-name{font-weight:' + ty.nameWeight + '}',
			'.gdv-platform{display:inline-flex;vertical-align:middle;width:19px;height:19px;margin-right:3px;align-items:center;justify-content:center}',
			'.gdv-platform svg{width:15px;height:15px;fill:currentColor}',
			'.gdv-emote{height:1.4em;vertical-align:middle}',
			'.gdv-badge{height:1.1em;vertical-align:middle;margin-right:3px}',
			'.gdv-portrait{flex:none;object-fit:cover;border-radius:' + (({ Rounded: '18%', Circle: '50%' })[images.portraitShape] || '0') + '}',
			'.gdv-line>.gdv-portrait{height:1.6em;width:1.6em;vertical-align:middle;margin-right:6px}',
			'.gdv-dialog{display:flex;align-items:flex-start;width:100%}',
			'.gdv-dialog>.gdv-portrait{width:' + images.portraitSize + 'px;height:' + images.portraitSize + 'px;margin:0 ' + gap + 'px 0 0}',
			'.gdv-dialog>.gdv-portrait.gdv-slot{position:absolute;top:50%;margin-top:' + (-images.portraitSize / 2) + 'px}',
			'.gdv-sliced{isolation:isolate}',
			'.gdv-skin{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;box-sizing:border-box;border-style:solid;border-color:transparent;pointer-events:none}',
			'.gdv-body{min-width:0;flex:1}',
			'.gdv-head{margin-bottom:2px}',
			'.gdv-line.gdv-anim,.gdv-log-line.gdv-anim{animation:gdv-appear .24s ease-out}',
			'.gdv-out{transition:opacity .4s;opacity:0!important}',
			'@keyframes gdv-appear{from{opacity:0;transform:translateY(4px)}to{transform:translateY(0)}}'
		];
		if (schema.fontFaces[st.font]) lines.unshift(schema.fontFaces[st.font]);
		if (visual.customCss) lines.push(String(visual.customCss));
		return lines.join('\n');
	}

	function nameColor(visual, platform) {
		var st = visual.style, ty = visual.typography;
		if (ty.nameColorMode === 'Custom') return ty.customNameColor;
		if (st.authorColor === 'Accent') return st.accentColor;
		if (st.authorColor && st.authorColor !== 'Platform') return st.foreground;
		return platform.nameColor;
	}

	function hash(text) { var h = 0; for (var i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) | 0; return Math.abs(h); }
	function avatarUrl(url) { return /^(https?:|data:image\/)/i.test(String(url || '')) ? String(url) : ''; }

	// Badges as the adapters send them: image URLs, { type: 'img', src } or { type: 'text', text }.
	function badges(list) {
		return (Array.isArray(list) ? list : [list]).map(function (badge) {
			var src = avatarUrl(typeof badge === 'string' ? badge : badge && badge.src), node;
			if (src) { node = document.createElement('img'); node.alt = ''; node.src = src; }
			else if (badge && badge.type === 'text' && badge.text) { node = document.createElement('span'); node.textContent = String(badge.text); }
			if (node) node.className = 'gdv-badge';
			return node;
		}).filter(Boolean);
	}

	// Picks one image of a set by rule. The seed is fixed per message, so a restyle keeps the choice.
	function pick(set, rule, payload, platform, seed) {
		set = set || [];
		if (rule === 'Avatar') {
			var avatar = avatarUrl(payload.chatimg);
			if (avatar || !set.length) return avatar;
			rule = 'Fixed per viewer';
		}
		if (!set.length || !rule || rule === 'Off') return '';
		var viewer = (platform.name || platform.id) + ':' + String(payload.chatname || '').toLowerCase();
		if (rule === 'Same for all') return mediaUrl(set[0].media);
		if (rule === 'Random per message') return mediaUrl(set[Math.floor(seed * set.length) % set.length].media);
		if (rule === 'By platform') {
			var own = set.filter(function (x) { return x.platform === platform.id; });
			set = own.length ? own : set.filter(function (x) { return x.platform === '*'; });
			if (!set.length) return '';
		}
		return mediaUrl(set[hash(viewer) % set.length].media);
	}

	function cssUrl(url) { return 'url("' + url.replace(/"/g, '%22') + '")'; }

	// Fill image: drawn inside the panel, over the panel color.
	function fillImage(line, images, url) {
		line.style.backgroundImage = cssUrl(url);
		line.style.backgroundSize = ({ Cover: 'cover', Tile: 'auto' })[images.boxFit] || '100% 100%';
		line.style.backgroundRepeat = images.boxFit === 'Tile' ? 'repeat' : 'no-repeat';
		line.style.backgroundPosition = 'center';
	}

	// Cut values in CSS shorthand order: "all", "top+bottom sides", "top sides bottom" or "top right bottom left".
	function cuts(text, fallback) {
		var v = String(text == null ? '' : text).replace(/^\s+|\s+$/g, '').split(/[\s,]+/).filter(Boolean).map(function (x) { return Math.max(0, Number(x) || 0); });
		if (!v.length) v = [fallback];
		if (v.length === 1) return [v[0], v[0], v[0], v[0]];
		if (v.length === 2) return [v[0], v[1], v[0], v[1]];
		if (v.length === 3) return [v[0], v[1], v[2], v[1]];
		return v.slice(0, 4);
	}

	// Removes the transparent margins of an image once per URL. Pixels with alpha 8 or less count as transparent,
	// so a faint shadow does not keep the margins.
	var trimmed = {};
	function trimImage(url, done) {
		var t = trimmed[url];
		if (t && t.url) { done(t); return; }
		if (t) { t.wait.push(done); return; }
		t = trimmed[url] = { wait: [done] };
		function finish(src) { t.url = src; var wait = t.wait; t.wait = []; wait.forEach(function (f) { f(t); }); }
		var img = new Image();
		img.onerror = function () { finish(url); };
		img.onload = function () {
			var w = img.naturalWidth, h = img.naturalHeight;
			try {
				var c = document.createElement('canvas');
				c.width = w;
				c.height = h;
				c.getContext('2d').drawImage(img, 0, 0);
				var d = c.getContext('2d').getImageData(0, 0, w, h).data, x0 = w, y0 = h, x1 = -1, y1 = -1;
				for (var y = 0; y < h; y++) for (var x = 0; x < w; x++) {
					if (d[(y * w + x) * 4 + 3] > 8) { if (x < x0) x0 = x; if (x > x1) x1 = x; if (y < y0) y0 = y; if (y > y1) y1 = y; }
				}
				if (x1 < 0 || (x0 === 0 && y0 === 0 && x1 === w - 1 && y1 === h - 1)) { finish(url); return; }
				var out = document.createElement('canvas');
				out.width = x1 - x0 + 1;
				out.height = y1 - y0 + 1;
				out.getContext('2d').drawImage(c, -x0, -y0);
				out.toBlob(function (blob) { finish(blob ? URL.createObjectURL(blob) : url); });
			} catch (e) { finish(url); }
		};
		img.src = url;
	}

	// 9-slice fill: the trimmed image is the whole panel. Corners keep their size, the edges and the
	// center stretch, and the text sits inside the center part.
	function sliceFill(line, images, url, pad) {
		var cut = cuts(images.boxSlice, 0), k = images.boxScale / 100;
		var width = cut.map(function (c) { return Math.round(c * k); });
		var skin = document.createElement('div');
		skin.className = 'gdv-skin';
		skin.style.borderWidth = width.join('px ') + 'px';
		line.insertBefore(skin, line.firstChild);
		line.className += ' gdv-sliced';
		line.style.background = 'transparent';
		line.style.border = '0';
		line.style.boxShadow = 'none';
		line.style.padding = width.map(function (w) { return (w + pad) + 'px'; }).join(' ');
		line.style.minHeight = (width[0] + width[2]) + 'px';
		trimImage(url, function (t) { skin.style.borderImage = cssUrl(t.url) + ' ' + cut.join(' ') + ' fill stretch'; });
		return width;
	}

	// Frame image: replaces the border, cut into nine parts so the corners keep their size.
	// A cut of 0 leaves that side out, so a strip can be the top or the bottom edge only.
	function frameImage(line, images, url) {
		var cut = cuts(images.frameSlice, images.frameEdge);
		line.style.borderStyle = 'solid';
		line.style.borderWidth = cut.join('px ') + 'px';
		line.style.borderImage = cssUrl(url) + ' ' + cut.join(' ') + (images.frameCenter ? ' fill' : '') + ' ' + (images.frameRepeat === 'Repeat' ? 'round' : 'stretch');
		line.style.backgroundClip = 'padding-box';
	}

	function accepts(visual, payload, platform) {
		return !!(payload && (payload.chatmessage || payload.chatname) && passes(visual, payload, platform || lookOf(visual, payload)));
	}

	function row(visual, payload, seed) {
		if (!payload) return null;
		var platform = lookOf(visual, payload);
		if (!accepts(visual, payload, platform)) return null;
		var chat = visual.chat, images = visual.images, log = chat.view === 'Log';
		var colors = visual.messageStyles[messageKind(payload)];
		var line = document.createElement('div');
		line.className = (log ? 'gdv-log-line' : 'gdv-line') + (chat.animation !== 'None' ? ' gdv-anim' : '');
		if (colors.foreground || platform.textColor !== visual.style.foreground) line.style.color = colors.foreground || platform.textColor;
		var fill = log ? '' : pick(images.boxes, images.boxRule, payload, platform, seed || 0);
		var frame = log ? '' : pick(images.frames, images.frameRule, payload, platform, ((seed || 0) * 7919) % 1);
		var sliced = fill && images.boxFit === 'Slice' ? sliceFill(line, images, fill, visual.style.padding) : null;
		if (fill && !sliced) fillImage(line, images, fill);
		if (frame) frameImage(line, images, frame);
		var portraitUrl = pick(images.portraits, images.portraitRule, payload, platform, seed || 0), portrait = null;
		if (portraitUrl) {
			portrait = document.createElement('img');
			portrait.className = 'gdv-portrait';
			portrait.alt = '';
			portrait.src = portraitUrl;
		}
		var target = line, outside = !log && portrait && images.portraitPlace === 'Outside';
		if (!log && visual.style.shape === 'Speech bubble' && !frame && !sliced) line.className += ' gdv-tail';
		if (!log && images.layout === 'Dialog') {
			line.className += ' gdv-dialog';
			if (portrait && !outside) line.appendChild(portrait);
			// A 9-slice panel with a left part as wide as the portrait: the portrait sits centered in that part.
			var size = images.portraitSize;
			if (portrait && !outside && sliced && sliced[3] >= size) {
				portrait.className += ' gdv-slot';
				portrait.style.left = Math.round((sliced[3] - size) / 2) + 'px';
				line.style.minHeight = (size + sliced[0] + sliced[2]) + 'px';
			}
			var body = document.createElement('div'), head = document.createElement('div');
			body.className = 'gdv-body';
			head.className = 'gdv-head';
			body.appendChild(head);
			line.appendChild(body);
			target = head;
		} else if (portrait && !outside) line.appendChild(portrait);
		if (chat.showPlatform !== false && platform.svg) {
			var icon = document.createElement('span');
			icon.className = 'gdv-platform';
			icon.style.color = platform.color;
			icon.innerHTML = '<svg viewBox="0 0 24 24">' + platform.svg + '</svg>';
			target.appendChild(icon);
		}
		if (chat.showBadges !== false) badges(payload.chatbadges).forEach(function (node) { target.appendChild(node); });
		if (chat.showAuthor !== false && payload.chatname) {
			var name = document.createElement('b');
			name.className = 'gdv-name';
			name.style.color = colors.nameColor || nameColor(visual, platform);
			var brackets = log && visual.log.nameFormat === 'Brackets';
			var colon = log && visual.log.nameFormat === 'Colon';
			var colored = log && visual.log.nameColon;
			if (brackets && !colored) target.appendChild(document.createTextNode('['));
			name.textContent = (brackets && colored ? '[' : '') + String(payload.chatname) + (colored ? (brackets ? ']' : colon ? ':' : '') : '');
			target.appendChild(name);
			target.appendChild(document.createTextNode((!colored && brackets ? ']' : !colored && colon ? ':' : '') + ' '));
		}
		if (target === line) line.appendChild(cleanMessage(payload.chatmessage));
		else {
			var text = document.createElement('div');
			text.className = 'gdv-text';
			text.appendChild(cleanMessage(payload.chatmessage));
			target.parentNode.appendChild(text);
		}
		if (!outside) return line;
		var item = document.createElement('div');
		item.className = 'gdv-item';
		item.appendChild(portrait);
		item.appendChild(line);
		return item;
	}

	function background(visual) {
		var cv = visual.canvas;
		var url = mediaUrl(cv.bgImage);
		if (!url) return null;
		var layer = document.createElement('div');
		layer.className = 'gdv-bg';
		if (cv.bgFit === 'Slice') {
			frameImage(layer, { frameSlice: cv.bgSlice, frameEdge: 32, frameCenter: true }, url);
		} else {
			layer.style.backgroundImage = cssUrl(url);
			layer.style.backgroundSize = ({ Cover: 'cover', Contain: 'contain', Stretch: '100% 100%', Tile: 'auto' })[cv.bgFit] || 'cover';
			layer.style.backgroundRepeat = cv.bgFit === 'Tile' ? 'repeat' : 'no-repeat';
			layer.style.backgroundPosition = cv.bgPosition.toLowerCase();
		}
		layer.style.opacity = String(cv.bgImageOpacity / 100);
		return layer;
	}

	function canvasFrame(container, visual) {
		var cv = visual.canvas, url = mediaUrl(cv.frameImage);
		container.style.borderStyle = '';
		container.style.borderWidth = '';
		container.style.borderImage = '';
		container.style.backgroundClip = '';
		if (url) frameImage(container, { frameSlice: cv.frameSlice, frameEdge: 16, frameRepeat: cv.frameRepeat }, url);
	}

	root.GDVRender = { css: css, accepts: accepts, row: row, background: background, canvasFrame: canvasFrame, layout: function (id, value) {
		if (value) layouts[id] = value;
		return layouts[id];
	} };
})(window);
