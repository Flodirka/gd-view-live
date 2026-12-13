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

function page(search = '?widget=w1&session=fixture') {
	const requests = [];
	const counts = { draws: 0, appended: 0 };
	let socket;
	// Count row insertions before any exit animations can remove them.
	function element() {
		return {
			childNodes: [], style: {}, classList: { add() {} }, querySelectorAll: () => [],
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
		setTimeout() {}, clearTimeout() {},
		fetch: () => new Promise(resolve => requests.push(resolve)),
		WebSocket: class {
			constructor() { socket = this; }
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
		if (node) node.message = payload.chatmessage;
		return node;
	};
	const container = element();
	sandbox.GDVOverlayPage.start(container, false);
	socket.onopen();
	const send = data => socket.onmessage({ data: JSON.stringify(data) });
	return {
		counts,
		message(bot, chatmessage = 'Hello') { send({ chatname: 'Fixture', chatmessage, bot }); },
		rows() {
			const list = container.childNodes.find(node => node.className === 'gdv-list');
			return list ? list.childNodes.map(node => node.message) : [];
		},
		refresh() {
			send({ event: 'overlay_settings_changed', widget_id: 'w1' });
			return requests.at(-1);
		},
		async respond(settings, request = requests.at(-1)) {
			request({ ok: !!settings, status: settings ? 200 : 404, json: async () => settings });
			await new Promise(resolve => setImmediate(resolve));
		}
	};
}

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

test('a missing or invalid widget clears chat and recovers without replay', async () => {
	for (const invalid of [null, { filters: { hideBots: 'true' } }, { filters: { muted: [1] } }, { chat: { source: 42 } }]) {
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
