// GD View Live overlay renderer. The editor preview and the OBS page both draw chat rows with
// this file, from the same visual payload (the gdvvisual URL parameter).
(function (root) {
	'use strict';

	var PLATFORMS = {
		twitch: { name: 'Twitch', color: '#a970ff', svg: '<path d="M4 2h18v13l-6 6h-5l-3 3v-3H4V2zm2 2v15h4v2l2-2h4l4-4V4H6zm4 3h2v7h-2zm5 0h2v7h-2z"/>' },
		youtube: { name: 'YouTube', color: '#ff4444', svg: '<path d="M22 7s-.2-2-2-2.5C18 4 12 4 12 4S6 4 4 4.5C2.2 5 2 7 2 7s-.5 2-.5 5S2 17 2 17s.2 2 2 2.5c2 .5 8 .5 8 .5s6 0 8-.5c1.8-.5 2-2.5 2-2.5s.5-2 .5-5S22 7 22 7zM10 8l6 4-6 4z"/>' },
		kick: { name: 'Kick', color: '#53d62c', svg: '<path d="M3 3h7v7h2V8h2V5h3V3h5v6h-3v3h-3v1h3v3h3v5h-7v-3h-3v-3h-2v6H3z"/>' },
		tiktok: { name: 'TikTok', color: '#ee8389', svg: '<path d="M15 2h3c0 3 2 5 5 5v4a9 9 0 0 1-5-2v8a6 6 0 1 1-6-6v4a2 2 0 1 0 2 2V2z"/>' },
		facebook: { name: 'Facebook Live', color: '#6e8bef', svg: '<path d="M14 22v-9h3l1-4h-4V7c0-1 .4-2 2-2h2V2h-4c-4 0-5 2-5 5v2H6v4h3v9z"/>' },
		discord: { name: 'Discord', color: '#8a94ee', svg: '<path d="M5 5a18 18 0 0 1 5-2l.5 2h3L14 3a18 18 0 0 1 5 2c2 4 3 8 2 12a20 20 0 0 1-5 3l-1-2c2-.5 3-1 4-2-4 2-10 2-14 0 1 1 2 1.5 4 2l-1 2a20 20 0 0 1-5-3c-1-4 0-8 2-12zm3 6a2 2 0 1 0 0 4 2 2 0 0 0 0-4zm8 0a2 2 0 1 0 0 4 2 2 0 0 0 0-4z"/>' },
		trovo: { name: 'Trovo', color: '#3fa37a' }
	};
	PLATFORMS.youtubeshorts = PLATFORMS.youtube;
	var OTHER = { name: '', color: '#c9bd9a', svg: '<circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" fill="none" stroke="currentColor" stroke-width="2"/>' };

	function platformOf(type) { return PLATFORMS[String(type || '').toLowerCase()] || OTHER; }
	function num(value, fallback) { var n = Number(value); return isFinite(n) ? n : fallback; }
	function alphaHex(alpha) { var v = Math.max(0, Math.min(255, Math.round(num(alpha, 90) * 2.55))).toString(16); return v.length < 2 ? '0' + v : v; }

	function decode(param) {
		if (!param) return null;
		try { return JSON.parse(decodeURIComponent(atob(param))); } catch (e) { return null; }
	}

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

	// Filters from the editor: platform, content type, bots, commands, words, muted users, length.
	function passes(visual, payload) {
		var chat = visual.chat || {}, f = visual.filters || {};
		var text = textOf(payload), lower = text.toLowerCase(), user = String(payload.chatname || '').toLowerCase();
		if (chat.source && platformOf(payload.type).name !== chat.source) return false;
		if (chat.content === 'Chat only' && isEvent(payload)) return false;
		if (chat.content === 'Alerts only' && !isEvent(payload)) return false;
		if (f.hideBots && payload.bot) return false;
		if (f.hideCommands && text.charAt(0) === '!') return false;
		if ((f.muted || []).indexOf(user) !== -1) return false;
		if ((f.words || []).some(function (w) { return lower.indexOf(w) !== -1; })) return false;
		return text.length >= num(f.minLength, 0);
	}

	function outline(width, color) {
		var out = [], w = num(width, 0);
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
		return num(st.radius, 8) + 'px';
	}

	function css(visual) {
		var st = visual.style || {}, ty = visual.typography || {}, cv = visual.canvas || {}, chat = visual.chat || {};
		var size = num(visual.size, 18), images = visual.images || {};
		var panel = st.background === 'transparent' ? 'transparent' : (st.panelColor || '#19141f') + alphaHex(st.panelAlpha);
		var gap = num(st.padding, 12);
		var shadow = st.shadow === 'Glow' ? '0 0 14px ' + (st.accentColor || '#ee9a3a') + '77' : st.shadow === 'Soft' ? '0 3px 12px #0005' : 'none';
		var lines = [
			'html,body{margin:0;background:transparent;overflow:hidden;height:100%}',
			// The chat scrolls inside a fixed canvas: rows sit in .gdv-list, and the canvas keeps the newest row in view.
			'.gdv-chat{position:relative;isolation:isolate;box-sizing:border-box;height:100%;overflow:hidden;padding:4px ' + num(ty.sidePadding, 0) + 'px;box-shadow:inset 0 0 0 2000px ' + (cv.canvasColor || '#000000') + alphaHex(num(cv.bgOpacity, 0)) + '}',
			'.gdv-list{box-sizing:border-box;min-height:100%;display:flex;flex-direction:column;gap:' + num(st.spacing, 8) + 'px;justify-content:' + (chat.alignment === 'Top' ? 'flex-start' : 'flex-end') + ';zoom:' + Math.max(0.25, num(chat.scale, 100) / 100) + '}',
			'.gdv-bg{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;pointer-events:none}',
			'.gdv-item{flex:none;display:flex;align-items:flex-start;gap:' + gap + 'px;max-width:100%}',
			'.gdv-item>.gdv-line{min-width:0;flex:0 1 auto}',
			'.gdv-item>.gdv-dialog{width:auto;flex:1 1 auto}',
			'.gdv-item>.gdv-portrait{width:' + num(images.portraitSize, 72) + 'px;height:' + num(images.portraitSize, 72) + 'px}',
			'.gdv-line{position:relative;flex:none;display:block;box-sizing:border-box;width:fit-content;max-width:100%;overflow-wrap:anywhere;line-height:1.4;text-shadow:' + ((outline(ty.strokeWidth, ty.strokeColor) + (ty.textShadow === 'None' ? '' : '0 1px 3px #000')).replace(/,$/, '') || 'none') + ';font-size:' + size + 'px;opacity:' + num(cv.opacity, 100) / 100 +
				';font-family:' + (st.fontFamily || 'Inter, system-ui, sans-serif') + ';font-weight:' + num(ty.fontWeight, 400) + ';color:' + (st.foreground || '#faf1cc') +
				';background:' + panel + ';border:' + num(st.borderWidth, 1) + 'px solid ' + (st.borderColor || '#6e5940') + ';border-radius:' + radius(st) + ';padding:' + num(st.padding, 12) + 'px;box-shadow:' + shadow +
				'}',
			// Speech bubble: a tail on the left edge, in the border color with the panel color inside.
			'.gdv-tail{margin-left:12px}',
			'.gdv-tail::before,.gdv-tail::after{content:"";position:absolute;top:14px;border-style:solid;border-color:transparent}',
			'.gdv-tail::before{left:' + (-12 - num(st.borderWidth, 1)) + 'px;border-width:8px 12px 8px 0;border-right-color:' + (num(st.borderWidth, 1) > 0 ? (st.borderColor || '#6e5940') : panel) + '}',
			'.gdv-tail::after{left:-11px;border-width:' + Math.max(0, 8 - num(st.borderWidth, 1)) + 'px ' + Math.max(0, 12 - num(st.borderWidth, 1)) + 'px ' + Math.max(0, 8 - num(st.borderWidth, 1)) + 'px 0;margin-top:' + num(st.borderWidth, 1) + 'px;border-right-color:' + panel + '}',
			'.gdv-name{font-weight:' + num(ty.nameWeight, 650) + '}',
			'.gdv-platform{display:inline-flex;vertical-align:middle;width:19px;height:19px;margin-right:3px;align-items:center;justify-content:center}',
			'.gdv-platform svg{width:15px;height:15px;fill:currentColor}',
			'.gdv-emote{height:1.4em;vertical-align:middle}',
			'.gdv-portrait{flex:none;object-fit:cover;border-radius:' + (({ Rounded: '18%', Circle: '50%' })[(visual.images || {}).portraitShape] || '0') + '}',
			'.gdv-line>.gdv-portrait{height:1.6em;width:1.6em;vertical-align:middle;margin-right:6px}',
			'.gdv-dialog{display:flex;align-items:flex-start;gap:' + num(st.padding, 12) + 'px;width:100%}',
			'.gdv-dialog>.gdv-portrait{width:' + num((visual.images || {}).portraitSize, 72) + 'px;height:' + num((visual.images || {}).portraitSize, 72) + 'px;margin:0}',
			'.gdv-dialog>.gdv-portrait.gdv-slot{position:absolute;top:50%;margin-top:' + (-num((visual.images || {}).portraitSize, 72) / 2) + 'px}',
			'.gdv-sliced{isolation:isolate}',
			'.gdv-skin{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;box-sizing:border-box;border-style:solid;border-color:transparent;pointer-events:none}',
			'.gdv-body{min-width:0;flex:1}',
			'.gdv-head{margin-bottom:2px}',
			'.gdv-line.gdv-anim{animation:gdv-appear .24s ease-out}',
			'.gdv-out{transition:opacity .4s;opacity:0!important}',
			'@keyframes gdv-appear{from{opacity:0;transform:translateY(4px)}to{transform:translateY(0)}}'
		];
		if (visual.customCss) lines.push(String(visual.customCss));
		return lines.join('\n');
	}

	function nameColor(visual, platform) {
		var st = visual.style || {}, ty = visual.typography || {};
		if (ty.nameColorMode === 'Custom') return ty.customNameColor;
		if (st.authorColor === 'Accent') return st.accentColor;
		if (st.authorColor && st.authorColor !== 'Platform') return st.foreground;
		return platform.color;
	}

	function hash(text) { var h = 0; for (var i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) | 0; return Math.abs(h); }
	function safeUrl(url) { return /^(https?:|data:image\/|media\/[\w-]+$)/i.test(String(url || '')) ? String(url) : ''; }

	// Picks one image of a set by rule. The seed is fixed per message, so a restyle keeps the choice.
	function pick(set, rule, payload, seed) {
		set = set || [];
		if (rule === 'Avatar') {
			var avatar = safeUrl(payload.chatimg);
			if (avatar || !set.length) return avatar;
			rule = 'Fixed per viewer';
		}
		if (!set.length || !rule || rule === 'Off') return '';
		var platform = platformOf(payload.type).name, viewer = platform + ':' + String(payload.chatname || '').toLowerCase();
		if (rule === 'Same for all') return safeUrl(set[0].url);
		if (rule === 'Random per message') return safeUrl(set[Math.floor(seed * set.length) % set.length].url);
		if (rule === 'By platform') {
			var own = set.filter(function (x) { return x.platform === platform; });
			set = own.length ? own : set.filter(function (x) { return !x.platform || x.platform === 'Any'; });
			if (!set.length) return '';
		}
		return safeUrl(set[hash(viewer) % set.length].url);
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
		var v = String(text == null ? '' : text).replace(/^\s+|\s+$/g, '').split(/[\s,]+/).filter(Boolean).map(function (x) { return Math.max(0, num(x, 0)); });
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
		var cut = cuts(images.boxSlice, 32), k = Math.max(1, num(images.boxScale, 100)) / 100;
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
		var cut = cuts(images.frameSlice, num(images.frameEdge, 16));
		line.style.borderStyle = 'solid';
		line.style.borderWidth = cut.join('px ') + 'px';
		line.style.borderImage = cssUrl(url) + ' ' + cut.join(' ') + (images.frameCenter ? ' fill' : '') + ' ' + (images.frameRepeat === 'Repeat' ? 'round' : 'stretch');
		line.style.backgroundClip = 'padding-box';
	}

	function row(visual, payload, seed) {
		if (!payload || (!payload.chatmessage && !payload.chatname) || !passes(visual, payload)) return null;
		var chat = visual.chat || {}, images = visual.images || {}, platform = platformOf(payload.type);
		var line = document.createElement('div');
		line.className = 'gdv-line' + (chat.animation && chat.animation !== 'None' ? ' gdv-anim' : '');
		var fill = pick(images.boxes, images.boxRule, payload, seed || 0);
		var frame = pick(images.frames, images.frameRule, payload, ((seed || 0) * 7919) % 1);
		var sliced = fill && images.boxFit === 'Slice' ? sliceFill(line, images, fill, num((visual.style || {}).padding, 12)) : null;
		if (fill && !sliced) fillImage(line, images, fill);
		if (frame) frameImage(line, images, frame);
		var portraitUrl = pick(images.portraits, images.portraitRule, payload, seed || 0), portrait = null;
		if (portraitUrl) {
			portrait = document.createElement('img');
			portrait.className = 'gdv-portrait';
			portrait.alt = '';
			portrait.src = portraitUrl;
		}
		var target = line, outside = portrait && images.portraitPlace === 'Outside';
		if ((visual.style || {}).shape === 'Speech bubble' && !frame && !sliced) line.className += ' gdv-tail';
		if (images.layout === 'Dialog') {
			line.className += ' gdv-dialog';
			if (portrait && !outside) line.appendChild(portrait);
			// A 9-slice panel with a left part as wide as the portrait: the portrait sits centered in that part.
			var size = num(images.portraitSize, 72);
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
		if (chat.showAuthor !== false && payload.chatname) {
			var name = document.createElement('b');
			name.className = 'gdv-name';
			name.style.color = nameColor(visual, platform);
			name.textContent = String(payload.chatname);
			target.appendChild(name);
			target.appendChild(document.createTextNode(' '));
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
		var cv = visual.canvas || {};
		if (!cv.bgImage) return null;
		var layer = document.createElement('div');
		layer.className = 'gdv-bg';
		layer.style.backgroundImage = 'url("' + String(cv.bgImage).replace(/"/g, '%22') + '")';
		layer.style.backgroundSize = ({ Cover: 'cover', Contain: 'contain', Stretch: '100% 100%', Tile: 'auto' })[cv.bgFit] || 'cover';
		layer.style.backgroundRepeat = cv.bgFit === 'Tile' ? 'repeat' : 'no-repeat';
		layer.style.backgroundPosition = String(cv.bgPosition || 'Center').toLowerCase();
		layer.style.opacity = String(num(cv.bgImageOpacity, 100) / 100);
		return layer;
	}

	// A chat list on one container: add() draws a payload, setVisual() restyles every row.
	function createChat(container, visual) {
		var style = document.createElement('style'), items = [], list = document.createElement('div');
		document.head.appendChild(style);
		container.classList.add('gdv-chat');
		list.className = 'gdv-list';
		function limit() { return Math.max(1, num((visual.chat || {}).limit, 8)); }
		function place(item) {
			item.node = row(visual, item.payload, item.seed);
			if (!item.node) return;
			list.appendChild(item.node);
			var showtime = num((visual.chat || {}).showtime, 0);
			if (showtime > 0) item.timer = setTimeout(function () { remove(item); }, showtime);
		}
		function remove(item, now) {
			var i = items.indexOf(item);
			if (i !== -1) items.splice(i, 1);
			clearTimeout(item.timer);
			if (!item.node) return;
			var node = item.node;
			if (now) { if (node.parentNode) node.parentNode.removeChild(node); return; }
			node.classList.add('gdv-out');
			setTimeout(function () { if (node.parentNode) node.parentNode.removeChild(node); }, 400);
		}
		function shown() { return items.filter(function (x) { return x.node; }); }
		// Remove oldest: rows that do not fit leave at once. Scroll: the canvas scrolls to the newest row.
		function follow(smooth) {
			var rows = shown();
			if ((visual.chat || {}).overflow === 'Remove oldest') {
				while (rows.length > 1 && container.scrollHeight > container.clientHeight + 1) remove(rows.shift(), true);
			}
			var top = container.scrollHeight - container.clientHeight;
			if (top <= 0) return;
			if (smooth && container.scrollTo) container.scrollTo({ top: top, behavior: 'smooth' });
			else container.scrollTop = top;
		}
		function trim() { var rows = shown(); while (rows.length > limit()) remove(rows.shift()); }
		function setVisual(next) {
			visual = next || {};
			style.textContent = css(visual);
			container.innerHTML = '';
			list.innerHTML = '';
			var bg = background(visual);
			if (bg) container.appendChild(bg);
			container.appendChild(list);
			items.forEach(function (item) { clearTimeout(item.timer); place(item); });
			trim();
			follow(false);
		}
		setVisual(visual);
		return {
			add: function (payload) {
				var item = { payload: payload, seed: Math.random() };
				items.push(item);
				place(item);
				trim();
				follow(true);
				// Images load after the row is placed and change its height.
				if (item.node) [].forEach.call(item.node.querySelectorAll('img'), function (img) { if (!img.complete) img.addEventListener('load', function () { follow(true); }); });
			},
			setVisual: setVisual
		};
	}

	root.GDVRender = { decode: decode, css: css, row: row, createChat: createChat, platformOf: platformOf };
})(window);
