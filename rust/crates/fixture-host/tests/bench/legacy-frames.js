// Test page for the legacy overlay pages in Edge (T195).
//
// The core sends overlay settings changes on the relay as
// {"overlay_settings_changed":{"widget_id":<id>|null},"out":4}. Legacy overlay pages
// in app/ also join with in:4 and must drop that frame: no event, contents or content.
//
// These pages are 1000 to 15000 lines of inline script. benchLegacyRun extracts the
// page's inbound-message function (the socket listener) and the page functions it
// calls, then runs them against recording stubs. A stub answers like an empty page
// (indexOf gives -1, has gives false, lists are empty), so a filter does not hide a
// real draw. A page variable starts with its literal default. Any DOM write (node
// created or appended, innerHTML or style set, classList change) counts as a draw.
// Timers that the frame starts run once.
//
// Every listener has a positive control: a frame that the page draws must write to the
// DOM in the same environment. Only then does "the settings frame writes nothing" mean
// something.
'use strict';

(function () {
	const globalEval = eval;
	const frames = [
		{ name: 'string id', frame: { overlay_settings_changed: { widget_id: 'w1' }, out: 4 } },
		{ name: 'null id', frame: { overlay_settings_changed: { widget_id: null }, out: 4 } },
		// The shape before T141. Its `event` is set, but it has no text and no amount, so no page draws it.
		{ name: 'old shape', frame: { event: 'overlay_settings_changed', widget_id: 'w1', out: 4 } }
	];

	// Frames that each page draws. The settings frame must not draw in the same environment.
	const chat = { chatname: 'Fixture', chatmessage: 'Hello', id: 1, type: 'twitch', out: 4 };
	const join = { chatname: 'Fixture', chatmessage: '!join', id: 1, type: 'twitch', out: 4 };
	const eventFrame = { chatname: 'Fixture', chatmessage: 'followed', event: 'follow', id: 2, type: 'twitch', out: 4 };
	const donation = { chatname: 'Fixture', chatmessage: 'Tip', hasDonation: '$5', donation: '$5', event: 'donation', id: 3, type: 'twitch', out: 4 };
	const viewers = { event: 'viewer_updates', meta: { twitch: 5 }, out: 4 };

	// A shared script that the page loads with a script tag, run on its own window object.
	async function shared(file, name) {
		const source = await (await fetch('/' + file)).text();
		const context = {};
		new Function('window', 'self', 'globalThis', source)(context, context, context);
		return context[name];
	}

	// Variables that the page sets at start-up from the link, which the test does not run.
	const relay = async () => ({ server2: true });
	const hype = async () => ({ viewerCountOrder: (await shared('shared/utils/viewerCountOrder.js', 'SSNViewerCountOrder')).create(new URLSearchParams()) });
	const tipjar = async () => ({ countMode: true, donationTypeFilter: '' });

	// Each entry is a text marker in the page source. The inbound function is the first
	// `function` after it. `draws` lists frames that the entry draws. `vars` sets page variables.
	const pages = {
		'events.html': [{ marker: "socketserver.addEventListener('message'", draws: { event: eventFrame } }],
		'dock.html': [
			{ marker: 'socketserver.addEventListener("message"', draws: { chat } },
			{ marker: 'socketserverExtension.addEventListener("message"', vars: relay, draws: { chat } }
		],
		'hype.html': [{ marker: "socketserver.addEventListener('message'", vars: hype, draws: { viewers } }],
		'battle.html': [
			{ marker: 'socketserver.addEventListener("message"', draws: { join } },
			{ marker: 'socketserverExtension.addEventListener("message"', vars: relay, draws: { join } }
		],
		'emotes.html': [
			{ marker: "socketserver.addEventListener('message'", draws: { chat } },
			{ marker: "socket.addEventListener('message'", draws: { chat } }
		],
		'games.html': [
			{ marker: 'socketserver.onmessage = ', draws: { chat } },
			{ marker: "socket.addEventListener('message'", draws: { chat } }
		],
		'featured.html': [{ marker: 'socketserver.addEventListener("message"', draws: { chat } }],
		'tipjar.html': [
			{ marker: 'socket.onmessage = ', vars: tipjar, draws: { donation } },
			{ marker: "socketserver.addEventListener('message'", vars: tipjar, draws: { donation } }
		]
	};

	const mutatingCalls = new Set([
		'appendChild', 'append', 'prepend', 'insertBefore', 'insertAdjacentHTML', 'insertAdjacentElement',
		'replaceChildren', 'replaceWith', 'cloneNode', 'importNode', 'createElement', 'createElementNS',
		'createTextNode', 'createDocumentFragment', 'remove', 'removeChild', 'setAttribute', 'removeAttribute'
	]);
	const realGlobals = new Set([
		'Object', 'Array', 'JSON', 'Math', 'Date', 'Number', 'String', 'Boolean', 'Map', 'Set', 'WeakMap', 'WeakSet',
		'RegExp', 'Promise', 'Symbol', 'Error', 'TypeError', 'parseInt', 'parseFloat', 'isNaN', 'isFinite',
		'encodeURIComponent', 'decodeURIComponent', 'encodeURI', 'decodeURI', 'undefined', 'NaN', 'Infinity'
	]);

	function inlineScripts(html) {
		return [...html.matchAll(/<script(?![^>]*\ssrc=)[^>]*>([\s\S]*?)<\/script>/g)].map(match => match[1]).join('\n');
	}

	// Return the text of the function that starts at `start` (a `function` keyword). The end
	// is the first closing brace after which the text compiles as a function expression.
	function functionAt(source, start) {
		for (let end = source.indexOf('}', start); end !== -1; end = source.indexOf('}', end + 1)) {
			const text = source.slice(start, end + 1);
			try {
				new Function('return (' + text + ')');
				return text;
			} catch (error) { /* an inner brace: keep looking */ }
		}
		throw new Error('No complete function at offset ' + start);
	}

	function namedFunctions(source) {
		const found = new Map();
		for (const match of source.matchAll(/(?:^|[\s;{}(])(async\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(/gm)) {
			if (!found.has(match[2])) found.set(match[2], source.indexOf(match[1] ? 'async' : 'function', match.index));
		}
		return found;
	}

	function inboundFunction(source, marker) {
		const at = source.indexOf(marker);
		if (at === -1) throw new Error('marker not found: ' + marker);
		const start = source.indexOf('function', at);
		if (start === -1) throw new Error('no function after marker: ' + marker);
		return functionAt(source, start);
	}

	// The page functions that the inbound function reaches, found by name.
	function reachableFunctions(source, entryText) {
		const all = namedFunctions(source);
		const wanted = new Map();
		const queue = [entryText];
		while (queue.length) {
			for (const name of [...queue.pop().matchAll(/[A-Za-z_$][\w$]*/g)].map(m => m[0])) {
				if (!all.has(name) || wanted.has(name)) continue;
				const text = functionAt(source, all.get(name));
				wanted.set(name, text);
				queue.push(text);
			}
		}
		return wanted;
	}

	// Stubs answer like an empty page: lookups find nothing, membership tests fail, lists are empty.
	// A filter such as list.indexOf(x) !== -1 then lets a real frame through to the draw code.
	function recorder() {
		const record = { mutations: [] };
		const children = new WeakMap();
		function stub(label) {
			return new Proxy(function () {}, {
				get(self, key) {
					if (key === Symbol.toPrimitive) return () => '';
					if (key === Symbol.iterator) return function* () {};
					if (typeof key === 'symbol' || key === 'then') return undefined;
					if (key === 'length' || key === 'size') return 0;
					return child(self, key, label);
				},
				set(self, key) {
					record.mutations.push('set ' + label + '.' + String(key));
					return true;
				},
				has() { return true; },
				apply(self, thisArg, args) {
					const name = label.split('.').pop();
					if (mutatingCalls.has(name) || /\.classList\.(add|remove|toggle|replace)$/.test(label)) {
						record.mutations.push('call ' + label + '()');
					}
					if (/^(indexOf|lastIndexOf|findIndex)$/.test(name)) return -1;
					if (/^(includes|has|some|test|startsWith|endsWith|contains|hasAttribute|matches|hasOwnProperty)$/.test(name)) return false;
					if (/^(querySelectorAll|getElementsBy\w+|filter|map|slice|concat|split|keys|values|entries)$/.test(name)) return [];
					if (/^(trim|toLowerCase|toUpperCase|replace|replaceAll|substring|substr|toString|join|toFixed|toLocaleString|toLocaleTimeString|normalize|trimStart|trimEnd)$/.test(name)) return '';
					if (/^(get|getAttribute|getItem|find|match|exec|closest)$/.test(name)) return null;
					if (/^(getElementById|querySelector|createElement|createElementNS|createTextNode|createDocumentFragment|cloneNode|appendChild|insertBefore|getComputedStyle|getBoundingClientRect|createElementFromHTML|createRange)$/.test(name)) return stub(label + '()');
					return undefined;
				},
				construct() { return stub(label + ' new'); }
			});
		}
		function child(owner, key, label) {
			let map = children.get(owner);
			if (!map) children.set(owner, map = new Map());
			if (!map.has(key)) map.set(key, stub(label + '.' + String(key)));
			return map.get(key);
		}
		return { record, stub };
	}

	const literal = /\b(?:var|let|const)\s+([A-Za-z_$][\w$]*)\s*=\s*(true|false|null|undefined|-?\d+(?:\.\d+)?|"[^"\n]*"|'[^'\n]*'|\[\s*\]|\{\s*\}|new (?:Map|Set|WeakMap)\(\))\s*[;,\n]/g;

	// A page variable starts with its declared literal default. A name that the page code only
	// reads as a value is undefined. A name that it uses as an object is a stub.
	function environment(source, vars, control) {
		const { record, stub } = recorder();
		const objects = new Set();
		for (const match of source.matchAll(/(?<![\w$.])([A-Za-z_$][\w$]*)\s*[.(\[]/g)) objects.add(match[1]);
		const own = new Map();
		const timers = [];
		for (const match of source.matchAll(literal)) {
			if (!own.has(match[1])) own.set(match[1], globalEval('(' + match[2] + ')'));
		}
		for (const [key, value] of Object.entries(vars || {})) own.set(key, value);
		const env = new Proxy({}, {
			has: () => true,
			get(target, key) {
				if (key === Symbol.unscopables) return undefined;
				if (typeof key === 'symbol') return undefined;
				if (key === 'console') return { log() {}, warn() {}, error() {}, info() {}, debug() {} };
				if (key === 'SSNOverlayControl') return control;
				if (realGlobals.has(key)) return globalThis[key];
				if (key === 'setTimeout' || key === 'setInterval') return (fn, delay, ...args) => timers.push({ fn, args });
				if (key === 'clearTimeout' || key === 'clearInterval') return () => {};
				if (key === 'window' || key === 'self' || key === 'parent' || key === 'top') return env;
				if (own.has(key)) return own.get(key);
				const value = objects.has(key) ? stub(key) : undefined;
				own.set(key, value);
				return value;
			},
			set(target, key, value) {
				own.set(key, value);
				return true;
			}
		});
		return { env, record, timers };
	}

	// A page may draw in a timer, so run every timer that the frame started, once.
	async function run(file, entry, frame) {
		const source = inlineScripts(await (await fetch('/' + file)).text());
		const entryText = inboundFunction(source, entry.marker);
		const helpers = reachableFunctions(source, entryText);
		// A page echoes callbacks on its socket. The echo is not a draw.
		const socket = { send() {}, readyState: 1 };
		const vars = Object.assign({ socketserver: socket, socket, socketserverExtension: socket }, entry.vars && await entry.vars());
		const control = await shared('shared/overlay-control-transport.js', 'SSNOverlayControl');
		const { env, record, timers } = environment(source, vars, control);
		const code = '(function (__env) { with (__env) {\n' +
			[...helpers.values()].join('\n') + '\nvar __entry = ' + entryText + ';\nreturn __entry; } })';
		const inbound = globalEval(code)(env);
		inbound.call(socket, { data: JSON.stringify(frame) });
		for (let pass = 0; pass < 3 && timers.length; pass++) {
			for (const { fn, args } of timers.splice(0)) if (typeof fn === 'function') await fn(...args);
		}
		return record.mutations;
	}

	// The DOM writes of one page entry for a frame it draws (`draw`) or a settings frame (`settings`).
	window.benchLegacyRun = function (file, index, kind, name) {
		const entry = pages[file][index];
		const frame = kind === 'draw' ? entry.draws[name] : frames.find(item => item.name === name).frame;
		return run(file, entry, frame);
	};

	// The harness itself: a page that renders records a DOM write.
	window.benchLegacyHarness = function () {
		const { env, record } = environment('document.x();', undefined, undefined);
		globalEval('(function (e) { with (e) { document.createElement("div"); } })')(env);
		return record.mutations;
	};
})();
