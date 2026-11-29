// Interface text lookup for GD View Live.
// Locale files: locales/<code>.json, listed in locales/languages.json; flat "area.element" keys, ICU-style messages:
//   "Connected to {name}"   "{count, plural, one {# viewer} other {# viewers}}"
// No ICU apostrophe quoting: write ’ in text. Arguments are inserted as given; escape user data first.
(function (global) {
	'use strict';

	var SOURCE = 'en';
	var PSEUDO = 'qps';
	var catalogs = {};
	var parsed = {};
	var warned = {};
	var plurals = {};
	var current = SOURCE;
	var scriptSrc = document.currentScript && document.currentScript.src;

	// Sync XHR keeps startup synchronous; it works for file:// pages in Electron and for http(s).
	function readJson(name) {
		try {
			var xhr = new XMLHttpRequest();
			xhr.open('GET', new URL('locales/' + name, scriptSrc || document.baseURI).href, false);
			xhr.send();
			if ((xhr.status === 200 || xhr.status === 0) && xhr.responseText) return JSON.parse(xhr.responseText);
		} catch (error) {
			console.error('Cannot read locales/' + name, error);
		}
		return null;
	}

	function readCatalog(code) {
		if (!Object.prototype.hasOwnProperty.call(catalogs, code)) catalogs[code] = /^[\w-]+$/.test(code) ? readJson(code + '.json') : null;
		return catalogs[code];
	}

	// Message parser: text, {name}, {name, plural, one {…} other {…} =0 {…}}, and # inside plural branches.
	function parseMessage(text) {
		var pos = 0;
		function parts(inPlural) {
			var out = [];
			var buf = '';
			while (pos < text.length) {
				var c = text.charAt(pos);
				if (c === '}') break;
				if (c === '#' && inPlural) {
					if (buf) out.push(buf);
					buf = '';
					out.push({ hash: true });
					pos++;
					continue;
				}
				if (c !== '{') {
					buf += c;
					pos++;
					continue;
				}
				if (buf) out.push(buf);
				buf = '';
				pos++;
				out.push(argument());
			}
			if (buf) out.push(buf);
			return out;
		}
		function word() {
			var m = /^\s*([^,{}\s]+)\s*/.exec(text.slice(pos));
			if (!m) throw new Error('Expected a name at ' + pos);
			pos += m[0].length;
			return m[1];
		}
		function argument() {
			var name = word();
			if (text.charAt(pos) === '}') {
				pos++;
				return { arg: name };
			}
			if (text.charAt(pos) !== ',') throw new Error('Expected , or } at ' + pos);
			pos++;
			var type = word();
			if (type !== 'plural' || text.charAt(pos) !== ',') throw new Error('Only plural arguments are supported: ' + name);
			pos++;
			var branches = {};
			for (;;) {
				var m = /^\s*/.exec(text.slice(pos));
				pos += m[0].length;
				if (text.charAt(pos) === '}') {
					pos++;
					break;
				}
				var selector = word();
				if (text.charAt(pos) !== '{') throw new Error('Expected { after ' + selector);
				pos++;
				branches[selector] = parts(true);
				if (text.charAt(pos) !== '}') throw new Error('Unclosed plural branch ' + selector);
				pos++;
			}
			if (!branches.other) throw new Error('Plural needs an "other" branch: ' + name);
			return { arg: name, plural: branches };
		}
		var result = parts(false);
		if (pos < text.length) throw new Error('Unexpected } at ' + pos);
		return result;
	}

	var ACCENTS = { a: 'à', b: 'ƀ', c: 'ç', d: 'ď', e: 'é', f: 'ƒ', g: 'ĝ', h: 'ĥ', i: 'î', j: 'ĵ', k: 'ķ', l: 'ļ', m: 'ɱ', n: 'ñ', o: 'ö', p: 'þ', q: 'ǫ', r: 'ŕ', s: 'š', t: 'ţ', u: 'û', v: 'ṽ', w: 'ŵ', x: 'ẋ', y: 'ý', z: 'ž', A: 'À', B: 'Ɓ', C: 'Ç', D: 'Ď', E: 'É', F: 'Ƒ', G: 'Ĝ', H: 'Ĥ', I: 'Î', J: 'Ĵ', K: 'Ķ', L: 'Ļ', M: 'Ṁ', N: 'Ñ', O: 'Ö', P: 'Þ', Q: 'Ǫ', R: 'Ŕ', S: 'Š', T: 'Ţ', U: 'Û', V: 'Ṽ', W: 'Ŵ', X: 'Ẋ', Y: 'Ý', Z: 'Ž' };

	// Pseudo-locale: every text run between tags is accented, padded and wrapped in ⟦…⟧.
	function pseudoText(text) {
		return text.split(/(<[^>]*>|&[#\w]+;)/).map(function (piece, index) {
			if (index % 2 || !/\S/.test(piece)) return piece;
			var body = piece.replace(/[A-Za-z]/g, function (c) { return ACCENTS[c]; });
			return '⟦' + body + new Array(Math.ceil(piece.trim().length * 0.3) + 1).join('~') + '⟧';
		}).join('');
	}

	function pseudoParts(list) {
		return list.map(function (part) {
			if (typeof part === 'string') return pseudoText(part);
			if (!part.plural) return part;
			var branches = {};
			Object.keys(part.plural).forEach(function (k) { branches[k] = pseudoParts(part.plural[k]); });
			return { arg: part.arg, plural: branches };
		});
	}

	function pluralCategory(n, lang) {
		var code = lang === PSEUDO ? SOURCE : lang;
		if (!plurals[code]) {
			try {
				plurals[code] = new Intl.PluralRules(code);
			} catch (_) {
				plurals[code] = new Intl.PluralRules(SOURCE);
			}
		}
		return plurals[code].select(n);
	}

	function render(list, vars, count, lang) {
		var out = '';
		for (var i = 0; i < list.length; i++) {
			var part = list[i];
			if (typeof part === 'string') out += part;
			else if (part.hash) out += String(count);
			else if (!vars || !Object.prototype.hasOwnProperty.call(vars, part.arg)) out += '{' + part.arg + '}';
			else if (!part.plural) out += String(vars[part.arg]);
			else {
				var n = Number(vars[part.arg]);
				var branch = part.plural['=' + n] || part.plural[pluralCategory(n, lang)] || part.plural.other;
				out += render(branch, vars, vars[part.arg], lang);
			}
		}
		return out;
	}

	function compiled(code, key) {
		var cacheKey = code + '\u0000' + key;
		if (Object.prototype.hasOwnProperty.call(parsed, cacheKey)) return parsed[cacheKey];
		var catalogCode = code === PSEUDO ? SOURCE : code;
		var catalog = readCatalog(catalogCode);
		var text = catalog && Object.prototype.hasOwnProperty.call(catalog, key) && key !== '_meta' ? catalog[key] : null;
		var result = null;
		if (typeof text === 'string') {
			try {
				result = parseMessage(text);
				if (code === PSEUDO) result = pseudoParts(result);
			} catch (error) {
				console.error('Invalid message ' + catalogCode + ':' + key + ' — ' + error.message);
			}
		}
		parsed[cacheKey] = result;
		return result;
	}

	// lang: optional locale code for text that is not interface text (bot messages); default is the interface language.
	function t(key, vars, lang) {
		var code = lang && (lang === SOURCE || lang === PSEUDO || readCatalog(lang)) ? lang : current;
		var list = compiled(code, key) || (code !== SOURCE && code !== PSEUDO ? compiled(SOURCE, key) : null);
		if (!list) {
			if (!warned[key]) {
				warned[key] = true;
				console.warn('Missing interface text: ' + key);
			}
			return key;
		}
		return render(list, vars, undefined, code);
	}

	function meta(code) {
		if (code === PSEUDO) return { name: 'Pseudo-locale (test)', dir: 'ltr' };
		var catalog = readCatalog(code);
		return (catalog && catalog._meta) || { name: code, dir: 'ltr' };
	}

	// The pseudo-locale is for development: offered when running from source (not from app.asar) or on request.
	function pseudoAllowed() {
		try {
			if (localStorage.getItem('gdv-i18n-dev') === '1') return true;
		} catch (_) { }
		return !/\/app\.asar\//.test(scriptSrc || '');
	}

	// locales/languages.json lists the shipped locale codes; tests keep it in step with the files.
	function languages() {
		var codes = (readJson('languages.json') || [SOURCE]).filter(function (code) { return code === SOURCE || readCatalog(code); });
		if (codes.indexOf(SOURCE) < 0) codes.unshift(SOURCE);
		if (pseudoAllowed()) codes.push(PSEUDO);
		return codes.map(function (code) { return { code: code, name: meta(code).name }; });
	}

	function setLanguage(code) {
		code = String(code || SOURCE);
		if (code !== PSEUDO && code !== SOURCE && !readCatalog(code)) code = SOURCE;
		current = code;
		var m = meta(code);
		document.documentElement.lang = code === PSEUDO ? 'en-XA' : code;
		document.documentElement.dir = m.dir === 'rtl' ? 'rtl' : 'ltr';
		return current;
	}

	global.gdvI18n = {
		t: t,
		setLanguage: setLanguage,
		language: function () { return current; },
		languages: languages,
		parse: parseMessage,
	};
})(window);
