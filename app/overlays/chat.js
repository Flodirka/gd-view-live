(function (root) {
	'use strict';

	var draw = root.GDVRender;
	// A chat list on one container: add() draws a payload, setVisual() restyles every row.
	function createChat(container, initial) {
		var visual, style = document.createElement('style'), items = [], list = document.createElement('div');
		document.head.appendChild(style);
		container.classList.add('gdv-chat');
		list.className = 'gdv-list';
		function limit() { return Math.max(1, visual.chat.limit); }
		function place(item) {
			item.node = draw.row(visual, item.payload, item.seed);
			if (!item.node) return;
			list.appendChild(item.node);
			var showtime = visual.chat.showtime;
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
			if (visual.chat.overflow === 'Remove oldest') {
				while (rows.length > 1 && container.scrollHeight > container.clientHeight + 1) remove(rows.shift(), true);
			}
			var top = container.scrollHeight - container.clientHeight;
			if (top <= 0) return;
			if (smooth && container.scrollTo) container.scrollTo({ top: top, behavior: 'smooth' });
			else container.scrollTop = top;
		}
		function trim() { var rows = shown(); while (rows.length > limit()) remove(rows.shift()); }
		function setVisual(next) {
			visual = root.GDVOverlaySchema.normalize(next);
			style.textContent = draw.css(visual);
			container.innerHTML = '';
			list.innerHTML = '';
			var bg = draw.background(visual);
			if (bg) container.appendChild(bg);
			container.appendChild(list);
			items.forEach(function (item) { clearTimeout(item.timer); place(item); });
			trim();
			follow(false);
		}
		setVisual(initial);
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

	draw.layout('chat', { create: createChat });
})(window);
