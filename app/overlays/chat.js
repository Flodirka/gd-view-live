(function (root) {
	'use strict';

	var draw = root.GDVRender;
	// A chat list on one container: add() draws a payload, setVisual() restyles every row.
	function createChat(container, initial, preview) {
		var visual, style = document.createElement('style'), items = [];
		// Only the editor can replay trimmed or expired samples when settings change.
		var samples = preview ? [] : null;
		var frame = document.createElement('div'), viewport = document.createElement('div'), list = document.createElement('div');
		document.head.appendChild(style);
		container.classList.add('gdv-chat-host');
		frame.className = 'gdv-chat';
		container.appendChild(frame);
		viewport.className = 'gdv-viewport';
		list.className = 'gdv-list';
		viewport.appendChild(list);
		function limit() { return Math.max(1, visual.chat.limit); }
		// A restyled row keeps its first show time (monotonic clock) and does not replay its entry animation.
		function place(item) {
			item.node = draw.row(visual, item.payload, item.seed);
			if (!item.node) return false;
			if (item.shown) item.node.classList.remove('gdv-anim');
			else item.shown = performance.now();
			var showtime = visual.chat.showtime;
			if (showtime > 0) {
				var left = showtime - (performance.now() - item.shown);
				if (left <= 0) return false;
				item.timer = setTimeout(function () { remove(item); }, left);
			}
			list.appendChild(item.node);
			return true;
		}
		function remove(item, now) {
			var i = items.indexOf(item);
			if (i !== -1) items.splice(i, 1);
			clearTimeout(item.timer);
			var node = item.node;
			if (now) { if (node.parentNode) node.parentNode.removeChild(node); return; }
			node.classList.add('gdv-out');
			setTimeout(function () { if (node.parentNode) node.parentNode.removeChild(node); }, 400);
		}
		// Remove oldest: rows that do not fit leave at once. Scroll: the viewport follows the newest row.
		function follow(smooth) {
			if (visual.chat.overflow === 'Remove oldest') {
				while (items.length > 1 && viewport.scrollHeight > viewport.clientHeight + 1) remove(items[0], true);
			}
			var top = viewport.scrollHeight - viewport.clientHeight;
			if (top <= 0) return;
			if (smooth && viewport.scrollTo) viewport.scrollTo({ top: top, behavior: 'smooth' });
			else viewport.scrollTop = top;
		}
		function trim() { while (items.length > limit()) remove(items[0]); }
		function clear() {
			items.forEach(function (item) { clearTimeout(item.timer); });
			items = [];
			if (samples) samples.length = 0;
			setVisual({});
		}
		function setVisual(next) {
			var animation = visual && visual.chat.animation;
			visual = root.GDVOverlaySchema.normalize(next);
			style.textContent = draw.css(visual);
			draw.canvasFrame(frame, visual);
			frame.innerHTML = '';
			list.innerHTML = '';
			var bg = draw.background(visual);
			if (bg) frame.appendChild(bg);
			frame.appendChild(viewport);
			items.forEach(function (item) { clearTimeout(item.timer); });
			if (samples) {
				items = samples.slice(-limit());
				var shown = animation === visual.chat.animation ? performance.now() : 0;
				items.forEach(function (item) { item.shown = shown; });
			}
			items = items.filter(place);
			trim();
			follow(false);
		}
		setVisual(initial);
		return {
			accepts: function (payload) { return draw.accepts(visual, payload); },
			add: function (payload) {
				var item = { payload: payload, seed: Math.random() };
				if (!place(item)) return;
				if (samples) {
					samples.push(item);
					if (samples.length > fields.chat.limit[3]) samples.shift();
				}
				items.push(item);
				trim();
				follow(true);
				// Images load after the row is placed and change its height.
				var node = item.node;
				[].forEach.call(node.querySelectorAll('img'), function (img) {
					if (!img.complete) img.addEventListener('load', function () { if (node.parentNode === list) follow(true); });
				});
			},
			setVisual: setVisual,
			clear: clear
		};
	}

	var fields = root.GDVOverlaySchema.fields;
	draw.layout('chat', {
		create: createChat,
		// Before the first settings: keep only rows the chat can draw.
		buffers: function (data) { return !!(data.chatmessage || data.chatname); },
		pendingLimit: fields.chat.limit[3]
	});
})(window);
