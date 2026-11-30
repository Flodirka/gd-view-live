'use strict';

// Reads the diagnostics a test build recorded (resources/gdv-diagnostics.js) and reports
// memory per run and which code ran or never ran.
// Usage: node scripts/diagnostics-report.js [diagnostics folder] [--json <file>]
// Default folder: %APPDATA%\gd-view-live\diagnostics

const fs = require('fs');
const os = require('os');
const path = require('path');
const { execFileSync } = require('child_process');

const repo = path.resolve(__dirname, '..', '..');
const args = process.argv.slice(2);
const jsonAt = args.indexOf('--json');
const jsonFile = jsonAt >= 0 ? path.resolve(args[jsonAt + 1]) : null;
const folderArg = args.find((arg, i) => !arg.startsWith('--') && (jsonAt < 0 || i !== jsonAt + 1));
const dir = path.resolve(folderArg || path.join(process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming'), 'gd-view-live', 'diagnostics'));
const median = list => { const s = [...list].sort((a, b) => a - b); return s.length ? s[Math.floor(s.length / 2)] : null; };
const peak = list => list.length ? Math.max(...list) : null;

function repoPath(url) {
	let p;
	try { p = decodeURIComponent(new URL(url).pathname); } catch (error) { return null; }
	const u = new URL(url);
	let rel = null;
	const fallback = p.indexOf('/social_stream_fallback/main/');
	const asar = p.search(/\/app\.asar(\.unpacked)?\//);
	if (fallback >= 0) rel = 'app/' + p.slice(fallback + '/social_stream_fallback/main/'.length);
	else if (asar >= 0) rel = 'desktop/' + p.slice(p.indexOf('/', asar + 1) + 1);
	else if (u.protocol === 'file:') rel = path.relative(repo, p.replace(/^\/([A-Za-z]:)/, '$1')).split(path.sep).join('/');
	else if (u.hostname === '127.0.0.1' || u.hostname === 'localhost') rel = 'app' + p;
	if (!rel || rel.startsWith('..')) return null;
	const full = path.join(repo, rel);
	return fs.existsSync(full) && fs.statSync(full).isFile() ? rel : null;
}

function runs() {
	const runsDir = path.join(dir, 'runs');
	if (!fs.existsSync(runsDir)) return [];
	return fs.readdirSync(runsDir).filter(name => name.endsWith('.json')).sort().map(name => {
		const run = JSON.parse(fs.readFileSync(path.join(runsDir, name), 'utf8'));
		const during = run.samples.filter(s => s[4] === 1);
		const outside = run.samples.filter(s => s[4] !== 1);
		const last = run.samples[run.samples.length - 1] || [0];
		return {
			startedAt: run.startedAt, version: run.version, minutes: +(last[0] / 60).toFixed(1),
			sessionMinutes: +(during.length * run.sampleSeconds / 60).toFixed(1),
			session: during.length ? { processes: median(during.map(s => s[1])), workingMB: median(during.map(s => s[2])), peakWorkingMB: peak(during.map(s => s[2])), privateMB: median(during.map(s => s[3])), peakPrivateMB: peak(during.map(s => s[3])) } : null,
			idle: outside.length ? { processes: median(outside.map(s => s[1])), workingMB: median(outside.map(s => s[2])), privateMB: median(outside.map(s => s[3])) } : null
		};
	});
}

function coverage() {
	const files = fs.existsSync(dir) ? fs.readdirSync(dir).filter(name => /^coverage-.+\.json$/.test(name)) : [];
	if (!files.length) return null;
	const newest = files.map(name => ({ name, time: fs.statSync(path.join(dir, name)).mtimeMs })).sort((a, b) => b.time - a.time)[0].name;
	const data = JSON.parse(fs.readFileSync(path.join(dir, newest), 'utf8'));
	const byFile = new Map();
	for (const [url, fns] of Object.entries(data.scripts)) {
		const rel = repoPath(url);
		if (!rel) continue;
		const map = byFile.get(rel) || new Map();
		for (const [key, [name, ran]] of Object.entries(fns)) {
			const known = map.get(key);
			map.set(key, [name, (known && known[1]) || ran]);
		}
		byFile.set(rel, map);
	}
	const scripts = [];
	for (const [rel, map] of byFile) {
		const size = fs.statSync(path.join(repo, rel)).size;
		const fns = [...map].map(([key, [name, ran]]) => { const [start, end] = key.split(':').map(Number); return { name, start, end, ran }; });
		const unused = fns.filter(f => !f.ran).sort((a, b) => a.start - b.start);
		let unusedBytes = 0, reach = -1;
		for (const f of unused) {
			if (f.end <= reach) continue;
			unusedBytes += f.end - Math.max(f.start, reach);
			reach = f.end;
		}
		scripts.push({ path: rel, bytes: size, functions: fns.length, functionsRun: fns.length - unused.length, unusedBytes: Math.min(unusedBytes, size), neverRun: unused.filter(f => f.name).map(f => f.name) });
	}
	scripts.sort((a, b) => b.unusedBytes - a.unusedBytes);
	const loaded = new Set(scripts.map(s => s.path));
	const tracked = execFileSync('git', ['ls-files', 'app', 'desktop'], { cwd: repo, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })
		.split('\n').filter(rel => /\.js$/.test(rel) && !/^desktop\/(node_modules|dist|tests|scripts)\//.test(rel) && !/^app\/thirdparty\//.test(rel));
	const notLoaded = tracked.filter(rel => !loaded.has(rel)).map(rel => ({ path: rel, bytes: fs.statSync(path.join(repo, rel)).size })).sort((a, b) => b.bytes - a.bytes);
	return { version: data.version, updatedAt: data.updatedAt, scripts, notLoaded };
}

const report = { folder: dir, runs: runs(), coverage: coverage() };
if (jsonFile) fs.writeFileSync(jsonFile, JSON.stringify(report, null, 1));

const kb = bytes => Math.round(bytes / 1024) + ' KB';
console.log(`Diagnostics: ${dir}`);
console.log('\nRuns (memory: median during a session, peak in brackets)');
for (const r of report.runs.slice(-10)) {
	const s = r.session ? `session ${r.sessionMinutes} min: ${r.session.processes} processes, private ${r.session.privateMB} MB (${r.session.peakPrivateMB}), working ${r.session.workingMB} MB (${r.session.peakWorkingMB})` : 'no session';
	const i = r.idle ? `; idle: private ${r.idle.privateMB} MB, working ${r.idle.workingMB} MB` : '';
	console.log(`- ${r.startedAt} ${r.version}, ${r.minutes} min: ${s}${i}`);
}
if (report.coverage) {
	const c = report.coverage;
	console.log(`\nCode run in ${c.version} (updated ${c.updatedAt})`);
	for (const s of c.scripts.filter(x => x.unusedBytes > 20 * 1024).slice(0, 25)) {
		console.log(`- ${s.path}: ${kb(s.unusedBytes)} of ${kb(s.bytes)} never ran; ${s.functionsRun}/${s.functions} functions ran`);
	}
	console.log(`\nOwn scripts that never loaded: ${c.notLoaded.length}, ${kb(c.notLoaded.reduce((t, f) => t + f.bytes, 0))}`);
	for (const f of c.notLoaded.slice(0, 15)) console.log(`- ${f.path} (${kb(f.bytes)})`);
} else {
	console.log('\nNo code coverage recorded yet.');
}
