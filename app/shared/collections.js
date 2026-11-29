// Counters and quotes: the rules that turn a chat message into a counter hit or a quote reply.
// Loaded by the hub before background.js and by the desktop interface, so both surfaces read the
// same stored lists. Classic script: works in the extension, Electron and Node tests.
(function (root, factory) {
	var api = factory();
	if (typeof module === "object" && module.exports) {
		module.exports = api;
	}
	if (root) {
		root.SSNCollections = api;
	}
})(typeof window !== "undefined" ? window : this, function () {
	function parseList(value) {
		if (Array.isArray(value)) {
			return value;
		}
		if (typeof value === "string" && value.trim()) {
			try {
				const parsed = JSON.parse(value);
				if (Array.isArray(parsed)) {
					return parsed;
				}
			} catch (e) {}
		}
		return [];
	}

	function normalise(text) {
		return String(text === undefined || text === null ? "" : text).trim().toLowerCase();
	}

	function counterHit(text, counters) {
		const wanted = normalise(text);
		if (!wanted) {
			return null;
		}
		const list = parseList(counters);
		for (let i = 0; i < list.length; i++) {
			const counter = list[i];
			if (!counter || !counter.trigger || normalise(counter.trigger) !== wanted) {
				continue;
			}
			const value = Number(counter.value) || 0;
			return {id: counter.id, index: i, name: counter.name || counter.trigger, value, reply: (counter.name || counter.trigger) + ": " + value};
		}
		return null;
	}

	// Returns a new list; the caller decides when to persist it. A counter with the next value
	// carries the reply so the same number is answered and stored.
	function increment(counters, id) {
		const list = parseList(counters);
		for (let i = 0; i < list.length; i++) {
			if (list[i] && list[i].id === id) {
				const next = Object.assign({}, list[i], {value: (Number(list[i].value) || 0) + 1});
				const copy = list.slice();
				copy[i] = next;
				return {list: copy, counter: next, reply: (next.name || next.trigger) + ": " + next.value};
			}
		}
		return null;
	}

	// !quote answers with the most recent saved quote, matching the interface's old behaviour.
	function quoteReply(text, quotes) {
		if (normalise(text) !== "!quote") {
			return null;
		}
		const list = parseList(quotes);
		if (!list.length) {
			return null;
		}
		const quote = list[list.length - 1];
		return quote && quote.text ? String(quote.text) : null;
	}

	return {parseList, counterHit, increment, quoteReply};
});
