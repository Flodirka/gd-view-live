// Test page for overlay.html in Edge (T195). benchPage(search, before) loads the
// scripts of overlay.html into a new frame with recording stand-ins for fetch,
// WebSocket, timers and the clock, starts the overlay on a detached container
// and returns controls. Timers run only when a test calls runTimers().
'use strict';

const tick = () => new Promise(resolve => setTimeout(resolve, 0));
const invalidJson = new SyntaxError('Invalid settings JSON');
let installing = null;

// Called by the frame before the overlay scripts load.
window.benchInstall = function (win) {
	const state = installing;
	win.setTimeout = (fn, ms) => { state.timers.set(++state.timerId, { fn, ms }); return state.timerId; };
	win.clearTimeout = id => { state.timers.delete(id); };
	win.performance = { now: () => state.clock.now };
	win.fetch = () => new Promise(resolve => state.requests.push(resolve));
	win.WebSocket = class {
		constructor(url) { state.socket = this; state.socketUrl = url; }
		send() {}
	};
	// Count row insertions before any exit animation can remove them.
	const append = win.Node.prototype.appendChild;
	win.Node.prototype.appendChild = function (node) {
		if (this.className === 'gdv-list') state.counts.appended++;
		return append.call(this, node);
	};
};

window.benchPage = async function (search = '?widget=w1&session=fixture&localserverport=17833', before) {
	const state = { requests: [], timers: new Map(), timerId: 0, clock: { now: 1000 }, counts: { draws: 0, appended: 0 } };
	installing = state;
	const frame = document.createElement('iframe');
	await new Promise(resolve => {
		frame.onload = resolve;
		frame.src = '/bench-frame.html' + search;
		document.body.appendChild(frame);
	});
	const win = frame.contentWindow;
	const row = win.GDVRender.row;
	win.GDVRender.row = (visual, payload, seed) => {
		state.counts.draws++;
		const node = row(visual, payload, seed);
		if (node) node.message = payload.chatmessage;
		return node;
	};
	if (before) before(win);
	const container = win.document.createElement('div');
	win.GDVOverlayPage.start(container, false);
	state.socket.onopen();
	const send = data => state.socket.onmessage({ data: JSON.stringify(data) });
	return {
		counts: state.counts,
		requests: state.requests,
		clock: state.clock,
		win,
		frame() { return container.childNodes[0]; },
		timers: () => [...state.timers.values()],
		listNodes() {
			const viewport = [...this.frame().childNodes].find(node => node.className === 'gdv-viewport');
			return viewport ? [...viewport.childNodes[0].childNodes] : [];
		},
		socketUrl: () => state.socketUrl,
		// Runs the timers that exist now; timers they add wait for the next call.
		runTimers(filter = () => true) {
			for (const [id, timer] of [...state.timers]) {
				if (!filter(timer)) continue;
				state.timers.delete(id);
				timer.fn();
			}
		},
		send,
		disconnect() { state.socket.onclose(); },
		reconnect() { state.socket.onopen(); },
		async fail(kind, request = state.requests.at(-1)) {
			if (kind === 'network') request(Promise.reject(new TypeError('Failed to fetch')));
			else request({ ok: false, status: kind, async json() { return null; } });
			await tick();
		},
		appearance() {
			const style = win.document.head.querySelector('style');
			return {
				background: [...this.frame().childNodes].some(node => node.className === 'gdv-bg'),
				css: style ? style.textContent : ''
			};
		},
		message(bot, chatmessage = 'Hello', chatname = 'Fixture') { send({ chatname, chatmessage, bot }); },
		rows() { return this.listNodes().map(node => node.message); },
		refresh(widgetId = 'w1') {
			send({ overlay_settings_changed: { widget_id: widgetId } });
			return state.requests.at(-1);
		},
		async respond(settings, request = state.requests.at(-1)) {
			request({ ok: !!settings, status: settings ? 200 : 404, async json() {
				if (settings === invalidJson) throw invalidJson;
				return settings;
			} });
			await tick();
		}
	};
};
window.benchInvalidJson = invalidJson;
