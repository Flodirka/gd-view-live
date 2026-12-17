'use strict';

// Checks the interface locale files against the code:
// - every key the code uses exists in locales/en.json;
// - every key in locales/en.json is used;
// - every message parses (placeholders and plurals);
// - every other locale has only known keys, the same placeholders and an "other" plural branch;
// - locales/languages.json lists exactly the locale files.
// Every key must appear in code as a string literal: _t('area.key'), or _k('area.key') in a table read later
// through _t(variable). List computed Rust Setup keys explicitly.

const assert = require('assert');
const fs = require('fs');
const path = require('path');
const vm = require('vm');

const root = path.resolve(__dirname, '..');
const sources = ['app.js', 'index.html'];
// The Rust window reads the same files: locale.t("area.key"), or a `*_key: "area.key"` field.
const rustSources = [
	'../rust/crates/app/src/main.rs',
	'../rust/crates/app/src/obs.rs',
	'../rust/crates/app/src/overlays.rs',
	'../rust/crates/app/src/shell.rs',
	'../rust/crates/app/src/platform_apps.rs',
	'../rust/crates/app/src/ports.rs',
	'../rust/crates/app/src/preferences_ui.rs',
	'../rust/crates/app/src/stream_ui.rs',
	'../rust/crates/app/src/sources.rs',
];
const rustComputedKeys = {
	'../rust/crates/app/src/platform_apps.rs': [
		'apps.twitch.title',
		'apps.twitch.help',
		'apps.youtube.title',
		'apps.youtube.help',
	],
	'../rust/crates/app/src/sources.rs': [
		'sources.choice.youtube_sticker_images',
	],
};
const localeDir = path.join(root, 'locales');

const sandbox = { window: {}, document: { currentScript: null, baseURI: 'file:///', documentElement: {} }, URL, Intl, console };
vm.runInNewContext(fs.readFileSync(path.join(root, 'i18n.js'), 'utf8'), sandbox);
const parse = sandbox.window.gdvI18n.parse;

function readLocale(code) {
	return JSON.parse(fs.readFileSync(path.join(localeDir, `${code}.json`), 'utf8'));
}

// Collect the keys computed from editor fields, choice lists and Slint labels.
function editorKeys(used) {
	const bindings = '../rust/crates/app/src/overlays/bindings.rs';
	const slint = '../rust/crates/app/ui/overlays.slint';
	const schema = '../app/shared/gdv-schema.js';
	const rust = fs.readFileSync(path.join(root, bindings), 'utf8');
	const markup = fs.readFileSync(path.join(root, slint), 'utf8');
	const schemaText = fs.readFileSync(path.join(root, schema), 'utf8');
	const fields = rust.slice(rust.indexOf('fn fields('), rust.indexOf('fn image_rule('));
	const keys = [...fields.matchAll(/=>\s*\("[^"]*",\s*"([^"]*)"\)/g)]
		.flatMap(m => m[1].split(' ').filter(Boolean));
	const options = rust.slice(rust.indexOf('let choices = match key'), rust.indexOf('_ if field[0] == "enum"'));
	// Font family names fall back to their own names. The two generic families are translated.
	const optionLabels = [...options.matchAll(/"([^"\n]*\|[^"\n]*)"(?:,|\s*})/g)]
		.flatMap(m => m[1].startsWith('Inter / system|') ? ['Serif', 'Monospace'] : m[1].split('|'));
	for (const [, key, values] of schemaText.matchAll(/"(\w+)":\s*\["enum",\s*"[^"\n]+",\s*(\[[^\]\n]+\])/g)) {
		if (keys.includes(key)) optionLabels.push(...JSON.parse(values));
	}
	const add = (key, file) => used.set(`editor.${key}`, file);
	for (const key of keys) add(key, bindings);
	for (const label of optionLabels) add(`option.${label.toLowerCase().replaceAll(' ', '_')}`, bindings);
	for (const [, key] of rust.matchAll(/\b(?:self|this)\.t\("(\w+)"\)/g)) add(key, bindings);
	for (const key of ['verticalPadding', 'sample1', 'sample2', 'sample3', 'sample4', 'sample5']) add(key, bindings);
	for (const [, key] of markup.matchAll(/\bEditorUi\.t\("(\w+)"\)/g)) add(key, slint);
	for (const [, labels] of markup.matchAll(/for (?:title|section|label|mode)\b[^:]*?(\["[\s\S]*?)\s*:\s*(?:Segment|VerticalLayout)/g)) {
		for (const [, key] of labels.matchAll(/"(\w+)"/g)) add(key, slint);
	}
	for (const key of ['on', 'off']) add(key, slint);
}

function usedKeys() {
	const used = new Map();
	for (const file of sources) {
		const text = fs.readFileSync(path.join(root, file), 'utf8');
		for (const m of text.matchAll(/\b_[tk]\(\s*(['"])([^'"]+)\1/g)) {
			if (!used.has(m[2])) used.set(m[2], file);
		}
	}
	for (const file of rustSources) {
		const text = fs.readFileSync(path.join(root, file), 'utf8');
		// Setup also selects literal keys in match arms before looking them up.
		for (const m of text.matchAll(/(?:\bt\(|_key:)\s*"([^"]+)"|"((?:apps|obs|overlays|ports|prefs|sources|stream)\.[a-z_]+(?:\.[a-z_]+)*)"/g)) {
			const key = m[1] || m[2];
			if (!used.has(key)) used.set(key, file);
		}
		for (const key of rustComputedKeys[file] || []) used.set(key, file);
	}
	editorKeys(used);
	return used;
}

function signature(parts, out = new Set()) {
	for (const part of parts) {
		if (typeof part === 'string' || part.hash) continue;
		out.add(part.plural ? `${part.arg}:plural` : part.arg);
		if (part.plural) for (const branch of Object.values(part.plural)) signature(branch, out);
	}
	return out;
}

function messageKeys(locale) {
	return Object.keys(locale).filter(key => key !== '_meta');
}

const problems = [];
const english = readLocale('en');
const used = usedKeys();
const defined = new Set(messageKeys(english));

for (const [key, file] of used) if (!defined.has(key)) problems.push(`missing in en.json: ${key} (used in ${file})`);
for (const key of defined) if (!used.has(key)) problems.push(`unused in en.json: ${key}`);

const englishSignatures = {};
for (const key of defined) {
	try {
		englishSignatures[key] = [...signature(parse(english[key]))].sort().join(',');
	} catch (error) {
		problems.push(`invalid message en:${key}: ${error.message}`);
	}
}

for (const file of fs.readdirSync(localeDir).filter(f => f.endsWith('.json') && f !== 'en.json' && f !== 'languages.json')) {
	const code = file.slice(0, -5);
	const locale = readLocale(code);
	if (!locale._meta || !locale._meta.name) problems.push(`${code}.json has no _meta.name`);
	for (const key of messageKeys(locale)) {
		if (!defined.has(key)) {
			problems.push(`unknown key in ${code}.json: ${key}`);
			continue;
		}
		try {
			const sig = [...signature(parse(locale[key]))].sort().join(',');
			if (sig !== englishSignatures[key]) problems.push(`placeholders differ in ${code}:${key}: "${sig}" vs en "${englishSignatures[key]}"`);
		} catch (error) {
			problems.push(`invalid message ${code}:${key}: ${error.message}`);
		}
	}
}

const files = fs.readdirSync(localeDir).filter(f => /^[\w-]+\.json$/.test(f) && f !== 'languages.json').map(f => f.slice(0, -5)).sort();
const listed = JSON.parse(fs.readFileSync(path.join(localeDir, 'languages.json'), 'utf8')).slice().sort();
if (files.join() !== listed.join()) problems.push(`languages.json lists [${listed}] but the locale files are [${files}]`);
if (files.includes('qps')) problems.push('qps is the built-in pseudo-locale; remove qps.json');

for (const problem of problems) console.log(problem);
assert.strictEqual(problems.length, 0, `${problems.length} localization problems`);
console.log(`PASS ${defined.size} keys, all used and defined.`);
