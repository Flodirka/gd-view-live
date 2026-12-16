'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const app = path.resolve(__dirname, '../../app');
const html = fs.readFileSync(path.join(app, 'overlay.html'), 'utf8');
const hidden = { chat: { limit: 3 }, filters: { hideBots: true } };
const visible = { chat: { limit: 3 }, filters: { hideBots: false } };
const invalidJson = new SyntaxError('Invalid settings JSON');

function page(search = '?widget=w1&session=fixture', before) {
	const requests = [];
	const timers = new Map();
	let timerId = 0;
	const clock = { now: 1000 };
	const counts = { draws: 0, appended: 0 };
	let socket, socketUrl;
	// Count row insertions before any exit animations can remove them.
	function element() {
		return {
			childNodes: [], style: {}, querySelectorAll: () => [],
			classList: (() => {
				const names = new Set();
				return { add: name => names.add(name), remove: name => names.delete(name), contains: name => names.has(name) };
			})(),
			set innerHTML(value) {
				this.textContent = value;
				this.childNodes = value ? [{ nodeType: 3, nodeValue: value }] : [];
			},
			appendChild(node) {
				if (this.className === 'gdv-list') counts.appended++;
				this.childNodes.push(node);
				node.parentNode = this;
			},
			removeChild(node) { this.childNodes.splice(this.childNodes.indexOf(node), 1); }
		};
	}
	const sandbox = vm.createContext({
		document: { head: element(), createElement: element, createTextNode: element, createDocumentFragment: element },
		location: { search }, URLSearchParams,
		performance: { now: () => clock.now },
		// Timers run only when a test calls runTimers().
		setTimeout(fn, ms) { timers.set(++timerId, { fn, ms }); return timerId; },
		clearTimeout(id) { timers.delete(id); },
		fetch: () => new Promise(resolve => requests.push(resolve)),
		WebSocket: class {
			constructor(url) { socket = this; socketUrl = url; }
			send() {}
		}
	});
	sandbox.window = sandbox.parent = sandbox.self = sandbox;
	for (const [, file] of html.matchAll(/<script src="\.\/([^"]+)"/g)) {
		vm.runInContext(fs.readFileSync(path.join(app, file), 'utf8'), sandbox, { filename: file });
	}
	const row = sandbox.GDVRender.row;
	sandbox.GDVRender.row = (visual, payload, seed) => {
		counts.draws++;
		const node = row(visual, payload, seed);
		if (node) {
			node.message = payload.chatmessage;
			if (/\bgdv-anim\b/.test(node.className)) node.classList.add('gdv-anim');
		}
		return node;
	};
	if (before) before(sandbox);
	const container = element();
	sandbox.GDVOverlayPage.start(container, false);
	socket.onopen();
	const send = data => socket.onmessage({ data: JSON.stringify(data) });
	return {
		counts,
		requests,
		frame() { return container.childNodes[0]; },
		clock,
		timers: () => [...timers.values()],
		listNodes() {
			const viewport = this.frame().childNodes.find(node => node.className === 'gdv-viewport');
			return viewport ? viewport.childNodes[0].childNodes : [];
		},
		socketUrl: () => socketUrl,
		// Runs the timers that exist now; timers they add wait for the next call.
		runTimers(filter = () => true) {
			for (const [id, timer] of [...timers]) {
				if (!filter(timer)) continue;
				timers.delete(id);
				timer.fn();
			}
		},
		send,
		disconnect() { socket.onclose(); },
		reconnect() { socket.onopen(); },
		async fail(kind, request = requests.at(-1)) {
			if (kind === 'network') request(Promise.reject(new TypeError('Failed to fetch')));
			else request({ ok: false, status: kind, async json() { return null; } });
			await new Promise(resolve => setImmediate(resolve));
		},
		appearance() {
			return {
				background: this.frame().childNodes.some(node => node.className === 'gdv-bg'),
				css: sandbox.document.head.childNodes[0].textContent
			};
		},
		message(bot, chatmessage = 'Hello', chatname = 'Fixture') { send({ chatname, chatmessage, bot }); },
		rows() {
			return this.listNodes().map(node => node.message);
		},
		refresh(widgetId = 'w1') {
			send({ overlay_settings_changed: { widget_id: widgetId } });
			return requests.at(-1);
		},
		async respond(settings, request = requests.at(-1)) {
			request({ ok: !!settings, status: settings ? 200 : 404, async json() {
				if (settings === invalidJson) throw invalidJson;
				return settings;
			} });
			await new Promise(resolve => setImmediate(resolve));
		}
	};
}

test('both views resolve adapter colors and apply each wildcard field independently', async () => {
	const p = page();
	const platforms = { twitch: { nameColor: '#123456' }, '*': { nameColor: '#abc', textColor: '#def' } };
	await p.respond({ platforms, chat: { showPlatform: false } });
	p.send({ adapter: 'twitch', type: 'youtube', chatname: 'Fixture', chatmessage: 'first' });
	p.send({ adapter: 'constructor', type: 'youtube', chatname: 'Other', chatmessage: 'second' });
	assert.deepEqual(p.listNodes().map(row => [row.className, row.style.color, row.childNodes[0].style.color]), [
		['gdv-line', '#ddeeff', '#123456'],
		['gdv-line', '#ddeeff', '#aabbcc']
	]);
	await p.respond({ platforms, chat: { view: 'Log', showPlatform: false }, log: { nameFormat: 'Colon', nameColon: true } }, p.refresh());
	assert.deepEqual(p.listNodes().map(row => [row.className, row.style.color, row.childNodes[0].textContent]), [
		['gdv-log-line', '#ddeeff', 'Fixture:'],
		['gdv-log-line', '#ddeeff', 'Other:']
	]);
});

test('legacy settings migrate platform filters and image tags to adapter ids', async () => {
	const p = page();
	const media = { id: 'asset_' + '1'.repeat(32) };
	await p.respond({
		chat: { source: 'YouTube' },
		images: { boxRule: 'By platform', boxes: [{ platform: 'YouTube', media }] }
	});
	p.send({ type: 'youtubeshorts', chatname: 'First', chatmessage: 'legacy' });
	p.send({ type: 'youtube', adapter: 'twitch', chatname: 'Second', chatmessage: 'blocked' });
	assert.deepEqual(p.rows(), ['legacy']);
	assert.match(p.listNodes()[0].style.backgroundImage, RegExp(media.id));
	await p.respond({ chat: { source: 'youtube', view: 'Log' }, images: {
		boxRule: 'By platform', boxes: [{ platform: 'youtube', media }]
	} }, p.refresh());
	assert.deepEqual(p.rows(), ['legacy']);
	assert.equal(p.listNodes()[0].style.backgroundImage, undefined);
});

test('canvas padding sets the top and bottom inset in both views; side padding sets the sides', async () => {
	const p = page();
	const viewport = () => p.appearance().css.match(/\.gdv-viewport\{[^}]*padding:([^;}]*)/)[1];
	const insets = [];
	for (const [view, padding] of [['Cards', 3], ['Cards', 4], ['Cards', 5], ['Log', 4]]) {
		await p.respond({ chat: { view }, canvas: { padding }, typography: { sidePadding: 6 } }, insets.length ? p.refresh() : undefined);
		insets.push(viewport());
	}
	assert.deepEqual(insets, ['3px 6px', '4px 6px', '5px 6px', '4px 6px']);
});

test('the sliced canvas and frame sit outside the scrolling viewport and clear on refresh', async () => {
	const p = page();
	const media = { id: 'asset_' + '2'.repeat(32) };
	await p.respond({ canvas: { bgImage: media, bgFit: 'Slice', bgSlice: '5 8', frameImage: media, frameRepeat: 'Repeat' } });
	const frame = p.frame();
	const [bg, viewport] = frame.childNodes;
	assert.equal(viewport.className, 'gdv-viewport');
	assert.equal(bg.className, 'gdv-bg');
	assert.match(bg.style.borderImage, /5 8 5 8 fill stretch$/);
	assert.match(frame.style.borderImage, /16 16 16 16 round$/);
	await p.respond({}, p.refresh());
	assert.equal(frame.style.borderImage, '');
	assert.deepEqual(frame.childNodes.map(node => node.className), ['gdv-viewport']);
});

test('initial settings and a style refresh preserve allowed chat in order', async () => {
	const p = page();
	p.message(true, 'early bot');
	p.message(false, 'first');
	assert.equal(p.counts.appended, 0);
	await p.respond(hidden);
	assert.deepEqual(p.rows(), ['first']);
	const update = p.refresh();
	p.message(false, 'second');
	await p.respond({ ...hidden, style: { foreground: '#123456' } }, update);
	assert.deepEqual(p.rows(), ['first', 'second']);
});

test('lifting a filter never restores removed or previously blocked messages', async () => {
	const p = page();
	await p.respond(visible);
	p.message(true, 'formerly visible');
	assert.deepEqual(p.rows(), ['formerly visible']);
	const tighten = p.refresh();
	p.message(true, 'before tightening');
	assert.equal(p.counts.appended, 1);
	await p.respond(hidden, tighten);
	assert.deepEqual(p.rows(), []);
	const loosen = p.refresh();
	p.message(true, 'before lifting');
	assert.equal(p.counts.appended, 1);
	p.message(false, 'allowed');
	await p.respond(visible, loosen);
	assert.deepEqual(p.rows(), ['allowed']);
	p.message(true, 'new bot');
	assert.deepEqual(p.rows(), ['allowed', 'new bot']);
});

test('filter lists trim and lowercase entries and ignore empty strings', async () => {
	const p = page();
	const filters = { muted: ['  MuTedViewer  '], words: ['  BlOCked  '] };
	await p.respond({ filters });
	p.message(false, 'muted author', 'mUTEDviewer');
	p.message(false, 'message with BLOCKED text');
	p.message(false, 'allowed');
	const initial = p.rows();
	await p.respond({ filters: { muted: [...filters.muted, ''], words: [...filters.words, '', '  '] } }, p.refresh());
	p.message(false, 'also allowed', '');
	assert.deepEqual([initial, p.rows()], [['allowed'], ['allowed', 'also allowed']]);
});

test('a missing or invalid widget clears chat and recovers without replay', async () => {
	for (const invalid of [null, invalidJson, { filters: { hideBots: 'true' } }, { filters: { muted: [1] } }, { chat: { source: 42 } }, { style: 'x' }, { chat: [] }]) {
		const p = page();
		await p.respond(hidden);
		p.message(false, 'old');
		p.message(true, 'hidden');
		assert.deepEqual(p.rows(), ['old']);
		const update = p.refresh();
		p.message(false, 'pending');
		await p.respond(invalid, update);
		p.message(true, 'during failure');
		assert.deepEqual(p.rows(), []);
		await p.respond(visible, p.refresh());
		p.message(false, 'recovered');
		assert.deepEqual(p.rows(), ['recovered']);
	}
});

test('an invalid widget id cannot fall back to an unscoped overlay', () => {
	for (const query of ['&widget=', '&widget=bad%2Fid', '']) {
		const p = page('?session=fixture' + query);
		p.message(true);
		assert.equal(p.counts.appended, query ? 0 : 1);
	}
});

test('a late response cannot replace newer widget settings', async () => {
	const p = page();
	const stale = p.refresh();
	await p.respond(hidden, p.refresh());
	await p.respond(visible, stale);
	p.message(true);
	assert.equal(p.counts.appended, 0);
	p.message(false);
	assert.equal(p.counts.appended, 1);
});

test('a later refresh drops messages queued before its notification', async () => {
	for (const intermediate of [hidden, null]) {
		const p = page();
		await p.respond(visible);
		const first = p.refresh();
		p.message(true, 'between notifications');
		const second = p.refresh();
		p.message(false, 'after second notification');
		await p.respond(intermediate, first);
		await p.respond(visible, second);
		assert.deepEqual(p.rows(), ['after second notification']);
	}
});

test('deleting a widget clears its background and custom CSS', async () => {
	const p = page();
	const color = '#123456';
	const customCss = '.gdv-chat{outline:2px solid red}';
	await p.respond({ canvas: {
		canvasColor: color, bgOpacity: 100,
		bgImage: { id: 'asset_0123456789abcdef0123456789abcdef' }
	}, customCss });
	function appearance() {
		const { background, css } = p.appearance();
		return { background, color: css.includes(color), customCss: css.includes(customCss) };
	}
	assert.deepEqual(appearance(), { background: true, color: true, customCss: true });
	await p.respond(null, p.refresh());
	assert.deepEqual(appearance(), { background: false, color: false, customCss: false });
});

test('restyling and changing filters respect the chat limit', async () => {
	const p = page();
	await p.respond(hidden);
	for (let i = 0; i < 1000; i++) p.message(true);
	assert.equal(p.counts.appended, 0);
	const before = p.counts.draws;
	await p.respond({ ...hidden, style: { foreground: '#123456' } }, p.refresh());
	const redrawn = p.counts.draws - before;
	await p.respond(visible, p.refresh());
	const appended = p.counts.appended;
	assert.ok(redrawn <= 3 && appended <= 3, 'limit=3 redrawn=' + redrawn + ' appended=' + appended);
	p.message(true);
	assert.equal(p.counts.appended, appended + 1);
});

test('overlay.html connects to the relay port named in localserverport', () => {
	const p = page('?widget=w1&session=fixture&localserver&localserverport=4321');
	assert.equal(p.socketUrl(), 'ws://127.0.0.1:4321');
});

test('a whole overlay_widgets write refreshes the page and another widget does not', async () => {
	const p = page();
	await p.respond(visible);
	p.message(true, 'shown');
	assert.deepEqual(p.rows(), ['shown']);
	const other = p.refresh('w2');
	await p.respond(hidden, other);
	assert.deepEqual(p.rows(), ['shown']);
	const whole = p.refresh(null);
	assert.notEqual(whole, other);
	await p.respond(hidden, whole);
	assert.deepEqual(p.rows(), []);
});

test('a reconnect fetches the settings again, including a change made while the relay was down', async () => {
	const p = page();
	await p.respond(visible);
	p.message(true, 'before outage');
	p.disconnect();
	// The change has no frame: the relay was down when it was saved.
	const before = p.requests.length;
	p.runTimers();
	assert.match(p.socketUrl(), /^ws:\/\/127\.0\.0\.1:/);
	p.reconnect();
	assert.equal(p.requests.length, before + 1);
	await p.respond(hidden);
	p.message(true, 'bot after reconnect');
	p.message(false, 'viewer after reconnect');
	assert.deepEqual(p.rows(), ['viewer after reconnect']);
});

test('a failed settings fetch retries with backoff and recovers', async () => {
	for (const kind of ['network', 500, 404]) {
		const p = page();
		await p.fail(kind);
		p.message(false, 'during failure');
		assert.deepEqual(p.rows(), [], String(kind));
		const delays = [];
		for (let i = 0; i < 8; i++) {
			const before = p.requests.length;
			p.runTimers(timer => { delays.push(timer.ms); return true; });
			assert.equal(p.requests.length, before + 1, String(kind));
			if (i < 7) await p.fail(kind);
		}
		assert.deepEqual(delays, [250, 500, 1000, 2000, 4000, 8000, 10000, 10000], String(kind));
		await p.respond(visible);
		p.message(false, 'recovered');
		assert.deepEqual(p.rows(), ['recovered'], String(kind));
	}
});

test('a newer refresh stops the retry of an older one', async () => {
	const p = page();
	await p.fail('network');
	const update = p.refresh();
	const count = p.requests.length;
	p.runTimers();
	assert.equal(p.requests.length, count);
	await p.respond(visible, update);
	p.message(false, 'shown');
	assert.deepEqual(p.rows(), ['shown']);
});

test('after a core restart the page shows the saved look once the overlay server answers', async () => {
	const p = page();
	await p.respond(visible);
	p.disconnect();
	p.runTimers();
	// The relay is back before the overlay server: the first fetch fails.
	p.reconnect();
	await p.fail('network');
	assert.deepEqual(p.rows(), []);
	p.runTimers();
	await p.respond({ ...hidden, style: { foreground: '#654321' } });
	assert.ok(p.appearance().css.includes('#654321'));
	p.message(true, 'bot');
	p.message(false, 'viewer');
	assert.deepEqual(p.rows(), ['viewer']);
});

test('a layout without chat code gets live settings and its first messages', async () => {
	const seen = { visuals: [], added: [] };
	const p = page('?widget=w1&session=fixture&layout=probe', sandbox => {
		sandbox.GDVRender.layout('probe', { create() {
			return {
				add(payload) { seen.added.push(payload.value); },
				setVisual(visual) { seen.visuals.push(visual.style && visual.style.foreground); },
				accepts() { return true; },
				clear() {}
			};
		} });
	});
	// No chat fields: the shared page must still keep it until the settings arrive.
	p.send({ value: 'first' });
	assert.deepEqual(seen.added, []);
	await p.respond({ style: { foreground: '#111111' } });
	assert.deepEqual(seen.added, ['first']);
	await p.respond({ style: { foreground: '#222222' } }, p.refresh());
	p.send({ value: 'second' });
	assert.equal(seen.visuals.at(-1), '#222222');
	assert.deepEqual(seen.added, ['first', 'second']);
});

test('a settings refresh keeps each row\'s remaining show time and does not replay its entry', async () => {
	const p = page();
	const timed = { chat: { limit: 3, showtime: 5000, animation: 'Fade' }, filters: { hideBots: false } };
	await p.respond(timed);
	p.message(false, 'first');
	assert.equal(p.listNodes()[0].classList.contains('gdv-anim'), true);
	p.clock.now += 3000;
	await p.respond({ ...timed, style: { foreground: '#123456' } }, p.refresh());
	assert.deepEqual(p.rows(), ['first']);
	assert.equal(p.listNodes()[0].classList.contains('gdv-anim'), false);
	const remaining = p.timers().map(timer => timer.ms).filter(ms => ms > 1000);
	assert.deepEqual(remaining, [2000]);
	// A row whose time ran out during the refresh is not shown again.
	p.clock.now += 2500;
	await p.respond({ ...timed, style: { foreground: '#654321' } }, p.refresh());
	assert.deepEqual(p.rows(), []);
});

test('a widget id outside the allowed pattern sends no settings request', () => {
	for (const query of ['&widget=bad%2Fid', '&widget=' + 'a'.repeat(65), '&widget=a.b']) {
		const p = page('?session=fixture' + query);
		assert.equal(p.requests.length, 0, query);
	}
	assert.equal(page('?session=fixture&widget=' + 'a'.repeat(64)).requests.length, 2);
});
