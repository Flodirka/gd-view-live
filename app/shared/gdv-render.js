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

	function outline(width, color) {
		var out = [], w = width;
		if (w <= 0) return '';
		for (var i = 0; i < 16; i++) {
			var a = i * Math.PI / 8;
			out.push((Math.cos(a) * w).toFixed(2) + 'px ' + (Math.sin(a) * w).toFixed(2) + 'px 0 ' + (color || '#000'));
		}
		return out.join(',') + ',';
	}

	function radius(g) {
		if (g.shape === 'Rectangle') return '0';
		if (g.shape === 'Pill') return '999px';
		return g.radius + 'px';
	}

	function pads(g) {
		return g.paddingSides ? [g.paddingTop, g.paddingRight, g.paddingBottom, g.paddingLeft] : [g.paddingY, g.padding, g.paddingY, g.padding];
	}

	// One box of a message part: fill, border, shape, shadow and the space inside. Every part uses it.
	// Slanted and Notched cut corners off the shape, so the cut adds to the space inside and text never reaches a cut corner.
	function box(node, g, accent) {
		var p = pads(g), s = node.style, c = g.cut, b = g.borderWidth, a = alphaHex(g.panelAlpha);
		var solid = g.background === 'transparent' ? 'transparent' : g.panelColor + a;
		var fill = g.background === 'gradient' ? 'linear-gradient(' + g.panelColor + a + ',' + g.panelColor2 + a + ')' : solid;
		if (g.shape === 'Slanted' || g.shape === 'Notched') {
			var clip = g.shape === 'Slanted' ? 'polygon(0 0,100% 0,calc(100% - ' + c + 'px) 100%,0 100%)'
				: 'polygon(' + c + 'px 0,100% 0,100% calc(100% - ' + c + 'px),calc(100% - ' + c + 'px) 100%,0 100%,0 ' + c + 'px)';
			if (g.shape === 'Slanted') p[1] += c;
			else { p[1] += Math.ceil(c / 2); p[3] += Math.ceil(c / 2); }
			// The shape is drawn by skins under the content: the border color, then the fill inset by the border width.
			// The box itself is not clipped, so its drop shadow follows the shape.
			s.background = 'transparent';
			[[0, b > 0 ? g.borderColor : fill], [b, fill]].slice(0, b > 0 ? 2 : 1).forEach(function (layer) {
				var skin = el('div', 'gdv-skin'), w = layer[0] + 'px';
				skin.style.cssText = 'top:' + w + ';right:' + w + ';bottom:' + w + ';left:' + w + ';border:0;clip-path:' + clip + ';background:' + layer[1];
				node.appendChild(skin);
			});
			node.classList.add('gdv-sliced');
			if (g.shadow !== 'None') s.filter = 'drop-shadow(' + (g.shadow === 'Glow' ? '0 0 6px ' + accent : '0 2px 4px #0008') + ')';
		} else {
			s.background = fill;
			s.border = b + 'px solid ' + g.borderColor;
			s.borderRadius = radius(g);
			s.boxShadow = shadow(g.shadow, accent);
			// The tail takes its own space beside the box, so it never covers a neighbor or leaves the overlay.
			if (g.shape === 'Speech bubble') {
				node.classList.add(g.tail === 'Bottom' ? 'gdv-tail-b' : 'gdv-tail');
				s.setProperty('--gdv-bw', b + 'px');
				s.setProperty('--gdv-edge', b > 0 ? g.borderColor : solid);
				s.setProperty('--gdv-fill', solid);
			}
		}
		s.padding = p.join('px ') + 'px';
		return node;
	}

	// Text of a part. An empty font or a size of 0 keeps the message text value.
	function text(node, t, color) {
		var s = node.style, family = schema.family(t.font);
		if (family) s.fontFamily = family;
		if (t.size) s.fontSize = t.size + 'px';
		if (t.fontWeight) s.fontWeight = t.fontWeight;
		if (color) s.color = color;
		s.textTransform = t.textCase === 'Uppercase' ? 'uppercase' : 'none';
		s.fontStyle = t.italic ? 'italic' : 'normal';
		return node;
	}

	function el(tag, className, part) {
		var node = document.createElement(tag);
		node.className = className;
		if (part) node.setAttribute('data-part', part);
		return node;
	}

	function shadow(kind, accent) {
		return kind === 'Glow' ? '0 0 14px ' + accent + '77' : kind === 'Soft' ? '0 3px 12px #0005' : 'none';
	}

	function css(visual) {
		var st = visual.style, ty = visual.typography, cv = visual.canvas, chat = visual.chat;
		var size = visual.size, images = visual.images, log = chat.view === 'Log';
		var gap = st.padding;
		var inset = cv.shadow === 'None' ? 0 : 16;
		// The overlay keeps room for the message shadow, so the overlay edge does not cut it.
		var reach = log ? 0 : ({ Soft: 8, Glow: 14 })[st.shadow] || 0;
		var lines = [
			'html,body{margin:0;background:transparent;overflow:hidden;height:100%}',
			'.gdv-chat-host{position:relative}',
			'.gdv-chat{position:absolute;top:' + inset + 'px;right:' + inset + 'px;bottom:' + inset + 'px;left:' + inset + 'px;isolation:isolate;box-sizing:border-box;overflow:hidden;border:' + cv.borderWidth + 'px solid ' + cv.borderColor + ';border-radius:' + cv.radius + 'px;box-shadow:' + shadow(cv.shadow, st.accentColor) + ';background:' + cv.canvasColor + alphaHex(cv.bgOpacity) + '}',
			'.gdv-viewport{box-sizing:border-box;height:100%;overflow:hidden;padding:' + Math.max(cv.padding, reach) + 'px ' + Math.max(ty.sidePadding, reach) + 'px}',
			'.gdv-list{box-sizing:border-box;min-height:100%;display:flex;flex-direction:column;justify-content:' + (chat.alignment === 'Top' ? 'flex-start' : 'flex-end') + ';zoom:' + (chat.scale / 100) + '}',
			'.gdv-bg{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;pointer-events:none}',
			'.gdv-list>*+*{margin-top:' + (log ? visual.log.lineSpacing : st.spacing) + 'px}',
			'.gdv-item{flex:none;display:flex;align-items:flex-start;max-width:100%}',
			'.gdv-item>.gdv-line{min-width:0;flex:0 1 auto}',
			'.gdv-item>.gdv-dialog{width:auto;flex:1 1 auto}',
			'.gdv-item>.gdv-portrait{width:' + images.portraitSize + 'px;height:' + images.portraitSize + 'px;margin-right:' + gap + 'px}',
			'.gdv-line,.gdv-log-line{position:relative;flex:none;display:block;box-sizing:border-box;width:fit-content;max-width:100%;overflow-wrap:anywhere;text-shadow:' + ((outline(ty.strokeWidth, ty.strokeColor) + (ty.textShadow === 'None' ? '' : '0 1px 3px #000')).replace(/,$/, '') || 'none') + ';font-size:' + size + 'px;opacity:' + cv.opacity / 100 +
				';font-family:' + st.fontFamily + ';font-weight:' + ty.fontWeight + ';color:' + st.foreground + ';line-height:' + visual.log.lineHeight / 100 +
				';text-transform:' + (st.textCase === 'Uppercase' ? 'uppercase' : 'none') + ';font-style:' + (st.italic ? 'italic' : 'normal') + '}',
			'.gdv-full{width:auto;align-self:stretch}',
			'.gdv-item.gdv-full>.gdv-line{flex:1 1 auto}',
			'.gdv-log-line>.gdv-portrait{height:1.2em;width:1.2em;vertical-align:middle;margin-right:6px}',
			// Speech bubble: the tail is the border color with the fill inside; it covers the border where it joins the box.
			'.gdv-tail{margin-left:calc(12px + 2 * var(--gdv-bw))}',
			'.gdv-tail-b{margin-bottom:calc(13px + 2 * var(--gdv-bw))}',
			'.gdv-tail::before,.gdv-tail::after,.gdv-tail-b::before,.gdv-tail-b::after{content:"";position:absolute;border-style:solid;border-color:transparent}',
			'.gdv-tail::before{top:calc(14px - var(--gdv-bw));left:calc(-12px - 2 * var(--gdv-bw));border-width:calc(8px + var(--gdv-bw)) calc(12px + 2 * var(--gdv-bw)) calc(8px + var(--gdv-bw)) 0;border-right-color:var(--gdv-edge)}',
			'.gdv-tail::after{top:14px;left:-12px;border-width:8px 12px 8px 0;border-right-color:var(--gdv-fill)}',
			'.gdv-tail-b::before{left:calc(14px - var(--gdv-bw));bottom:calc(-13px - 2 * var(--gdv-bw));border-width:calc(13px + 2 * var(--gdv-bw)) calc(15px + 2 * var(--gdv-bw)) 0 0;border-top-color:var(--gdv-edge)}',
			'.gdv-tail-b::after{left:14px;bottom:-13px;border-width:13px 15px 0 0;border-top-color:var(--gdv-fill)}',
			'.gdv-name{font-weight:' + ty.nameWeight + '}',
			// Marks of a line: platform icon, badges, name and time. Each is one block on the middle line of the text,
			// so a plate with its own space inside makes the line taller and never covers the next line.
			'.gdv-mark{display:inline-flex;align-items:center;vertical-align:middle;position:relative;box-sizing:border-box}',
			'.gdv-line>.gdv-mark,.gdv-log-line>.gdv-mark,.gdv-main>.gdv-mark{margin-right:.35em}',
			'.gdv-platform{justify-content:center}',
			'.gdv-platform svg{fill:currentColor}',
			'.gdv-badges>*+*{margin-left:2px}',
			'.gdv-emote{height:1.4em;vertical-align:middle}',
			'.gdv-badge{height:1.1em;vertical-align:middle}',
			'.gdv-inline{display:flex;align-items:baseline}',
			'.gdv-main{flex:1 1 auto;min-width:0}',
			'.gdv-inline>.gdv-right{flex:none;margin-left:.5em}',
			'.gdv-stack{flex:1 1 auto;min-width:0;display:flex;flex-direction:column}',
			'.gdv-head{position:relative;box-sizing:border-box}',
			'.gdv-hrow{display:flex;align-items:center}',
			'.gdv-hrow+.gdv-hrow{margin-top:2px}',
			'.gdv-side{display:flex;align-items:center}',
			'.gdv-side>*+*{margin-left:.35em}',
			'.gdv-center{flex:1 1 auto;justify-content:center}',
			'.gdv-right:not(:empty),.gdv-center:not(:empty){margin-left:.35em}',
			'.gdv-body{position:relative;box-sizing:border-box;min-width:0}',
			'.gdv-portrait{flex:none;object-fit:cover;border-radius:' + (({ Rounded: '18%', Circle: '50%' })[images.portraitShape] || '0') + '}',
			'.gdv-line>.gdv-portrait{height:1.6em;width:1.6em;vertical-align:middle;margin-right:6px}',
			'.gdv-dialog{display:flex;align-items:flex-start}',
			'.gdv-dialog>.gdv-portrait{width:' + images.portraitSize + 'px;height:' + images.portraitSize + 'px;margin:0 ' + gap + 'px 0 0}',
			'.gdv-dialog>.gdv-portrait.gdv-slot{position:absolute;top:50%;margin-top:' + (-images.portraitSize / 2) + 'px}',
			'.gdv-sliced{isolation:isolate}',
			'.gdv-skin{position:absolute;top:0;right:0;bottom:0;left:0;z-index:-1;box-sizing:border-box;border-style:solid;border-color:transparent;pointer-events:none}',
			'.gdv-line.gdv-anim,.gdv-log-line.gdv-anim{animation:gdv-appear .24s ease-out}',
			'.gdv-out{transition:opacity .4s;opacity:0!important}',
			'@keyframes gdv-appear{from{opacity:0;transform:translateY(4px)}to{transform:translateY(0)}}'
		];
		[st.font, visual.nameText.font, visual.timeText.font].forEach(function (font, i, all) {
			if (schema.fontFaces[font] && all.indexOf(font) === i) lines.unshift(schema.fontFaces[font]);
		});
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
	function sliceFill(line, images, url, space) {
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
		line.style.padding = width.map(function (w, i) { return (w + space[i]) + 'px'; }).join(' ');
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

	function accepts(visual, payload) {
		return !!(payload && (payload.chatmessage || payload.chatname));
	}

	function clock(payload) {
		var d = new Date(Number(payload.timestamp) || Date.now());
		return ('0' + d.getHours()).slice(-2) + ':' + ('0' + d.getMinutes()).slice(-2);
	}

	// Header lines: an element set to its own line gets one; the rest share the name line.
	// A line has a left, a center and a right side, so each element sits where its Align puts it.
	function headLines(parts, marks) {
		var own = ['icon', 'badges', 'time'].filter(function (k) { return marks[k] && parts[k + 'Line'] === 'Own line'; });
		var lines = own.map(function (k) { return [k]; });
		lines.push(['icon', 'badges', 'name', 'time'].filter(function (k) { return own.indexOf(k) === -1; }));
		return lines.filter(function (keys) { return keys.some(function (k) { return marks[k]; }); }).map(function (keys) {
			var line = el('div', 'gdv-hrow');
			['Left', 'Center', 'Right'].forEach(function (side) {
				var part = el('span', 'gdv-side gdv-' + side.toLowerCase());
				keys.forEach(function (k) { if (marks[k] && parts[k + 'Align'] === side) part.appendChild(marks[k]); });
				line.appendChild(part);
			});
			return line;
		});
	}

	function row(visual, payload, seed) {
		if (!payload) return null;
		var platform = lookOf(visual, payload);
		if (!accepts(visual, payload)) return null;
		var chat = visual.chat, images = visual.images, parts = visual.parts, log = chat.view === 'Log', st = visual.style;
		var accent = st.accentColor, layout = log ? 'Line' : images.layout;
		var colors = visual.messageStyles[messageKind(payload)];
		var line = el('div', (log ? 'gdv-log-line' : 'gdv-line') + (chat.animation !== 'None' ? ' gdv-anim' : ''), 'message');
		if (colors.foreground || platform.textColor !== st.foreground) line.style.color = colors.foreground || platform.textColor;
		if (!log) box(line, st, accent);
		var full = !log && parts.width === 'Full width';
		if (full) line.className += ' gdv-full';
		var fill = log ? '' : pick(images.boxes, images.boxRule, payload, platform, seed || 0);
		var frame = log ? '' : pick(images.frames, images.frameRule, payload, platform, ((seed || 0) * 7919) % 1);
		var sliced = fill && images.boxFit === 'Slice' ? sliceFill(line, images, fill, pads(st)) : null;
		if (fill && !sliced) fillImage(line, images, fill);
		if (frame) frameImage(line, images, frame);
		if (frame || sliced) line.classList.remove('gdv-tail', 'gdv-tail-b');
		var portraitUrl = pick(images.portraits, images.portraitRule, payload, platform, seed || 0), portrait = null;
		if (portraitUrl) {
			portrait = el('img', 'gdv-portrait', 'portrait');
			portrait.alt = '';
			portrait.src = portraitUrl;
		}
		var outside = !log && portrait && images.portraitPlace === 'Outside';

		// Marks: platform icon, badges, name and time.
		var marks = {};
		if (chat.showPlatform !== false && platform.svg) {
			var icon = el('span', 'gdv-mark gdv-platform', 'icon'), size = parts.iconSize;
			icon.style.color = platform.color;
			icon.innerHTML = '<svg viewBox="0 0 24 24" width="' + size + '" height="' + size + '">' + platform.svg + '</svg>';
			if (parts.iconStyle === 'Badge') box(icon, visual.iconBadge, accent);
			marks.icon = icon;
		}
		var badgeNodes = chat.showBadges !== false ? badges(payload.chatbadges) : [];
		if (badgeNodes.length) {
			marks.badges = el('span', 'gdv-mark gdv-badges', 'badges');
			badgeNodes.forEach(function (node) { marks.badges.appendChild(node); });
		}
		if (chat.showAuthor !== false && payload.chatname) {
			var plate = box(el('span', 'gdv-mark', 'name'), visual.namePlate, accent);
			var name = text(el('b', 'gdv-name'), visual.nameText, colors.nameColor || nameColor(visual, platform));
			var format = visual.log.nameFormat, brackets = format === 'Brackets', colon = format === 'Colon', colored = visual.log.nameColon;
			name.textContent = (brackets && colored ? '[' : '') + String(payload.chatname) + (colored ? (brackets ? ']' : colon ? ':' : '') : '');
			if (brackets && !colored) plate.appendChild(document.createTextNode('['));
			plate.appendChild(name);
			if (!colored && (brackets || colon)) plate.appendChild(document.createTextNode(brackets ? ']' : ':'));
			marks.name = plate;
		}
		if (parts.showTime) {
			var time = box(el('span', 'gdv-mark', 'time'), visual.timePlate, accent);
			time.appendChild(text(el('span', ''), visual.timeText, visual.timeText.color)).textContent = clock(payload);
			marks.time = time;
		}
		var message = el('span', 'gdv-text', 'text');
		message.appendChild(cleanMessage(payload.chatmessage));

		if (layout === 'Line') {
			// One line: marks, then the text. Right-aligned marks keep their own column, so they never sit on the text.
			var right = ['icon', 'badges', 'name', 'time'].filter(function (k) { return marks[k] && parts[k + 'Align'] === 'Right'; });
			var main = line;
			if (right.length) {
				var wrap = el('div', 'gdv-inline'), side = el('span', 'gdv-side gdv-right');
				main = el('span', 'gdv-main');
				right.forEach(function (k) { side.appendChild(marks[k]); delete marks[k]; });
				wrap.appendChild(main);
				wrap.appendChild(side);
				line.appendChild(wrap);
			}
			if (portrait && !outside) main.appendChild(portrait);
			['icon', 'badges', 'name', 'time'].forEach(function (k) { if (marks[k]) main.appendChild(marks[k]); });
			main.appendChild(message);
		} else {
			// Stacked and Dialog: a header box with the marks above a body box with the text.
			var stack = el('div', 'gdv-stack'), head = box(el('div', 'gdv-head', 'header'), visual.header, accent);
			var body = box(el('div', 'gdv-body', 'body'), visual.body, accent);
			headLines(parts, marks).forEach(function (node) { head.appendChild(node); });
			if (portrait && !outside && layout === 'Stacked') head.insertBefore(portrait, head.firstChild);
			body.appendChild(message);
			if (head.childNodes.length) stack.appendChild(head);
			body.style.marginTop = head.childNodes.length ? parts.innerGap + 'px' : '0';
			stack.appendChild(body);
			if (layout === 'Dialog') {
				line.className += ' gdv-dialog';
				if (portrait && !outside) {
					line.appendChild(portrait);
					// A 9-slice panel with a left part as wide as the portrait: the portrait sits centered in that part.
					var portraitSize = images.portraitSize;
					if (sliced && sliced[3] >= portraitSize) {
						portrait.className += ' gdv-slot';
						portrait.style.left = Math.round((sliced[3] - portraitSize) / 2) + 'px';
						line.style.minHeight = (portraitSize + sliced[0] + sliced[2]) + 'px';
					}
				}
			}
			line.appendChild(stack);
		}
		if (!outside) return line;
		var item = el('div', 'gdv-item' + (full ? ' gdv-full' : ''));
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
