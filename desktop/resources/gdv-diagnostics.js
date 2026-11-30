'use strict';

// Test-build diagnostics. Records memory use and which functions run, so a normal stream
// shows how heavy the app is and which inherited code it never uses.
// Active in prerelease builds (version with "-", such as 0.2.7-test.1), in source runs,
// or with GDVL_DIAGNOSTICS=1. Files stay in <userData>/diagnostics; nothing is sent anywhere.

const fs = require('fs');
const path = require('path');
const inspector = require('inspector');
const { app, ipcMain, webContents } = require('electron');

const SAMPLE_MS = 15000;
const COVERAGE_MS = 120000;
const KEEP_RUNS = 30;

const enabled = process.env.GDVL_DIAGNOSTICS === '1' || !app.isPackaged || app.getVersion().includes('-');
const startedAt = Date.now();
const samples = [];
const functions = new Map(); // url -> Map("start:end" -> [name, ran])
let mainSession = null;
let sessionOn = false;
let dir = null;
let runFile = null;

function merge(result) {
	for (const script of result || []) {
		const url = String(script.url || '').split(/[?#]/)[0];
		if (!url || url.startsWith('node:') || url.startsWith('internal')) continue;
		let fns = functions.get(url);
		if (!fns) functions.set(url, fns = new Map());
		for (const fn of script.functions) {
			const range = fn.ranges[0];
			const key = range.startOffset + ':' + range.endOffset;
			const ran = range.count > 0 ? 1 : 0;
			const known = fns.get(key);
			if (!known) fns.set(key, [fn.functionName, ran]);
			else if (ran) known[1] = 1;
		}
	}
}

function snapshotMain() {
	if (!mainSession) return;
	mainSession.post('Profiler.takePreciseCoverage', (error, data) => { if (!error) merge(data.result); });
}

async function snapshotRenderer(wc) {
	if (wc.isDestroyed() || !wc.debugger.isAttached()) return;
	try { merge((await wc.debugger.sendCommand('Profiler.takePreciseCoverage')).result); } catch (error) { }
}

async function startRendererCoverage(wc) {
	try {
		await wc.debugger.sendCommand('Profiler.enable');
		await wc.debugger.sendCommand('Profiler.startPreciseCoverage', { callCount: false, detailed: false });
	} catch (error) { }
}

function attach(wc) {
	try { wc.debugger.attach('1.3'); } catch (error) { return; }
	startRendererCoverage(wc);
	wc.on('did-start-navigation', (event, url, inPlace, isMainFrame) => {
		if (isMainFrame && !inPlace) snapshotRenderer(wc).then(() => startRendererCoverage(wc));
	});
}

function writeCoverage() {
	const file = path.join(dir, `coverage-${app.getVersion()}.json`);
	let saved = { version: app.getVersion(), runs: 0, scripts: {} };
	try { saved = JSON.parse(fs.readFileSync(file, 'utf8')); } catch (error) { }
	for (const [url, fns] of functions) {
		const target = saved.scripts[url] || (saved.scripts[url] = {});
		for (const [key, [name, ran]] of fns) {
			const known = target[key];
			target[key] = [name, known && known[1] ? 1 : ran];
		}
	}
	saved.updatedAt = new Date().toISOString();
	fs.writeFileSync(file, JSON.stringify(saved));
	functions.clear();
}

function writeRun() {
	fs.writeFileSync(runFile, JSON.stringify({
		version: app.getVersion(), packaged: app.isPackaged, startedAt: new Date(startedAt).toISOString(),
		sampleSeconds: SAMPLE_MS / 1000,
		columns: ['seconds', 'processes', 'workingMB', 'privateMB', 'session'],
		samples
	}));
}

function sample() {
	let workingKB = 0, privateKB = 0;
	const metrics = app.getAppMetrics();
	for (const m of metrics) {
		workingKB += m.memory.workingSetSize;
		privateKB += m.memory.privateBytes || 0;
	}
	samples.push([Math.round((Date.now() - startedAt) / 1000), metrics.length, Math.round(workingKB / 1024), Math.round(privateKB / 1024), sessionOn ? 1 : 0]);
}

async function saveCoverage() {
	snapshotMain();
	await Promise.all(webContents.getAllWebContents().map(snapshotRenderer));
	try { writeCoverage(); } catch (error) { console.warn('[GDV diagnostics] coverage not saved:', error.message); }
}

function pruneRuns(runsDir) {
	const files = fs.readdirSync(runsDir).filter(name => name.endsWith('.json')).sort();
	for (const name of files.slice(0, Math.max(0, files.length - KEEP_RUNS))) fs.rmSync(path.join(runsDir, name), { force: true });
}

// Call before main.js loads, so main-process coverage includes startup.
function begin() {
	if (!enabled) return;
	try {
		mainSession = new inspector.Session();
		mainSession.connect();
		mainSession.post('Profiler.enable');
		mainSession.post('Profiler.startPreciseCoverage', { callCount: false, detailed: false });
	} catch (error) { mainSession = null; }
	app.on('web-contents-created', (event, wc) => attach(wc));
	app.whenReady().then(() => {
		dir = path.join(app.getPath('userData'), 'diagnostics');
		const runsDir = path.join(dir, 'runs');
		fs.mkdirSync(runsDir, { recursive: true });
		pruneRuns(runsDir);
		runFile = path.join(runsDir, new Date(startedAt).toISOString().replace(/[:.]/g, '-') + '.json');
		sample();
		setInterval(() => { sample(); try { writeRun(); } catch (error) { } }, SAMPLE_MS).unref();
		setInterval(saveCoverage, COVERAGE_MS).unref();
		ipcMain.on('gdv:session-state', (event, running) => {
			const next = !!running;
			if (next === sessionOn) return;
			sessionOn = next;
			sample();
			if (!next) saveCoverage();
		});
	});
	app.on('will-quit', () => {
		if (!dir) return;
		try { sample(); writeRun(); } catch (error) { }
		snapshotMain();
		try { writeCoverage(); } catch (error) { }
	});
}

module.exports = { begin };
