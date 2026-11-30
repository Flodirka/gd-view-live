'use strict';

// Records which code GD View Live runs during a session, to find inherited code that never runs.
// The app runs from source with an empty profile, or with --profile <folder>.
// Without --manual, the script clicks through every safe control, starts and stops a session
// and loads the chat overlay. With --manual, you use the app yourself and close it when done.
// Usage: node scripts/coverage-run.js [--manual] [--profile <folder>] [--out <folder>]

const fs = require('fs');
const os = require('os');
const path = require('path');
const { _electron } = require('playwright-core');

const desktop = path.resolve(__dirname, '..');
const repo = path.resolve(desktop, '..');
const args = process.argv.slice(2);
const option = name => { const i = args.indexOf(name); return i >= 0 ? args[i + 1] : null; };
const manual = args.includes('--manual');
const out = path.resolve(option('--out') || fs.mkdtempSync(path.join(os.tmpdir(), 'gdvl-coverage-')));
const profile = path.resolve(option('--profile') || path.join(out, 'profile'));
const v8Dir = path.join(out, 'v8-main');
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
// Controls that sign in, delete data, leave the app or open other programs are not clicked.
const UNSAFE = /sign|login|log-in|logout|delete|remove|reset|clear|wipe|quit|exit|uninstall|external|open-folder|reveal|import|export|restore|backup|update|download|purchase|donate|support|link|url|mailto|http/i;

// Runs in the Electron main process: renderer coverage and loaded URLs for every webContents.
function installCollector({ app, webContents, dialog, shell }) {
    const state = global.__gdvCoverage = { functions: new Map(), urls: new Set(), attached: new Set() };
    const cancel = async () => ({ canceled: true, filePaths: [], filePath: undefined, response: 0 });
    dialog.showOpenDialog = cancel; dialog.showSaveDialog = cancel; dialog.showMessageBox = cancel;
    dialog.showOpenDialogSync = () => undefined; dialog.showSaveDialogSync = () => undefined; dialog.showMessageBoxSync = () => 0;
    shell.openExternal = async () => {}; shell.openPath = async () => ''; shell.showItemInFolder = () => {};
    const merge = result => {
        for (const script of result) {
            if (!script.url || script.url.startsWith('node:')) continue;
            for (const fn of script.functions) {
                const range = fn.ranges[0];
                const key = script.url + '#' + range.startOffset + ':' + range.endOffset;
                const known = state.functions.get(key);
                const ran = fn.ranges[0].count > 0;
                if (!known) state.functions.set(key, { url: script.url, name: fn.functionName, start: range.startOffset, end: range.endOffset, ran });
                else if (ran) known.ran = true;
            }
        }
    };
    const snapshot = async wc => {
        if (wc.isDestroyed() || !state.attached.has(wc.id)) return;
        try { merge((await wc.debugger.sendCommand('Profiler.takePreciseCoverage')).result); } catch (error) {}
    };
    const attach = async wc => {
        if (state.attached.has(wc.id)) return;
        try { wc.debugger.attach('1.3'); } catch (error) { return; }
        state.attached.add(wc.id);
        wc.debugger.on('message', (event, method, params) => {
            if (method === 'Network.requestWillBeSent') state.urls.add(params.request.url);
        });
        wc.on('destroyed', () => state.attached.delete(wc.id));
        try {
            await wc.debugger.sendCommand('Network.enable');
            await wc.debugger.sendCommand('Profiler.enable');
            await wc.debugger.sendCommand('Profiler.startPreciseCoverage', { callCount: true, detailed: false });
        } catch (error) {}
    };
    webContents.getAllWebContents().forEach(attach);
    app.on('web-contents-created', (event, wc) => attach(wc));
    state.timer = setInterval(() => webContents.getAllWebContents().forEach(snapshot), 3000);
    state.collect = async () => {
        await Promise.all(webContents.getAllWebContents().map(snapshot));
        return { functions: [...state.functions.values()], urls: [...state.urls] };
    };
}

async function clickThrough(page) {
    const done = new Set();
    let clicks = 0;
    for (let round = 0; round < 6; round++) {
        const targets = await page.evaluate(() => [...document.querySelectorAll('#app [data-action], #app button, #app [role="tab"]')]
            .filter(el => el.offsetParent !== null && !el.disabled)
            .map((el, index) => ({ index, key: (el.dataset.action || '') + '|' + (el.textContent || '').trim().slice(0, 40), action: el.dataset.action || '' })));
        const fresh = targets.filter(t => !done.has(t.key));
        if (!fresh.length) break;
        for (const target of fresh) {
            done.add(target.key);
            if (UNSAFE.test(target.key) || target.action === 'start' || target.action === 'stop') continue;
            const handle = (await page.$$('#app [data-action], #app button, #app [role="tab"]'))[target.index];
            if (!handle) continue;
            try { await handle.click({ timeout: 1500 }); clicks++; } catch (error) { continue; }
            await delay(250);
            await page.keyboard.press('Escape').catch(() => {});
        }
    }
    return clicks;
}

async function main() {
    fs.mkdirSync(profile, { recursive: true });
    const app = await _electron.launch({
        args: ['.', '--running-from-source'],
        cwd: desktop,
        env: { ...process.env, SSAPP_USER_DATA_DIR: profile, NODE_V8_COVERAGE: v8Dir },
        timeout: 120000
    });
    const page = await app.firstWindow();
    await page.waitForSelector('#app [data-action]', { timeout: 120000 });
    await app.evaluate(installCollector);
    // Reload so the interface and engine start again with coverage attached.
    await page.reload();
    await page.waitForSelector('#app [data-action]', { timeout: 120000 });
    const steps = [];
    if (manual) {
        console.error('Use the app now. Close the GD View Live window when you are done.');
        await page.waitForEvent('close', { timeout: 0 });
    } else {
        steps.push('clicks before session: ' + await clickThrough(page));
        const start = await page.$('#app [data-action="start"]:not([disabled])');
        if (start) { await start.click(); steps.push('session started'); await delay(15000); }
        else steps.push('session not started: no channel in the profile');
        await app.evaluate(async ({ BrowserWindow }) => {
            const overlay = new BrowserWindow({ show: false, width: 800, height: 600 });
            await overlay.loadURL('http://127.0.0.1:17880/overlay/main').catch(() => {});
            await new Promise(resolve => setTimeout(resolve, 8000));
            global.__gdvOverlay = overlay;
        });
        steps.push('overlay loaded');
        steps.push('clicks during session: ' + await clickThrough(page));
        const stop = await page.$('#app [data-action="stop"]:not([disabled])');
        if (stop) { await stop.click(); steps.push('session stopped'); await delay(3000); }
    }
    let renderer = { functions: [], urls: [] };
    try { renderer = await app.evaluate(() => global.__gdvCoverage.collect()); } catch (error) { steps.push('renderer collection failed: ' + error.message); }
    await app.close().catch(() => {});
    await delay(2000);
    const report = summarize(renderer, steps);
    fs.writeFileSync(path.join(out, 'coverage.json'), JSON.stringify(report, null, 1));
    console.log(JSON.stringify({ out, steps, totals: report.totals }, null, 2));
}

// Maps a loaded URL to a repository file.
function repoPath(url) {
    let rel = null;
    try {
        const u = new URL(url);
        if (u.protocol === 'file:') rel = path.relative(repo, decodeURIComponent(u.pathname.replace(/^\/([A-Za-z]:)/, '$1')));
        else if (u.hostname === '127.0.0.1' || u.hostname === 'localhost') rel = path.join('app', decodeURIComponent(u.pathname));
    } catch (error) { return null; }
    if (!rel || rel.startsWith('..')) return null;
    rel = rel.split(path.sep).join('/');
    return fs.existsSync(path.join(repo, rel)) && fs.statSync(path.join(repo, rel)).isFile() ? rel : null;
}

function summarize(renderer, steps) {
    const files = new Map();
    const add = (url, name, start, end, ran) => {
        const rel = repoPath(url);
        if (!rel) return;
        const file = files.get(rel) || { path: rel, functions: new Map() };
        const key = start + ':' + end;
        const known = file.functions.get(key);
        if (!known) file.functions.set(key, { name, start, end, ran });
        else if (ran) known.ran = true;
        files.set(rel, file);
    };
    for (const fn of renderer.functions) add(fn.url, fn.name, fn.start, fn.end, fn.ran);
    if (fs.existsSync(v8Dir)) {
        for (const name of fs.readdirSync(v8Dir)) {
            const data = JSON.parse(fs.readFileSync(path.join(v8Dir, name), 'utf8'));
            for (const script of data.result) {
                for (const fn of script.functions) {
                    const range = fn.ranges[0];
                    add(script.url, fn.functionName, range.startOffset, range.endOffset, range.count > 0);
                }
            }
        }
    }
    const loaded = new Set([...files.keys()]);
    for (const url of renderer.urls) { const rel = repoPath(url); if (rel) loaded.add(rel); }
    const rows = [];
    for (const file of files.values()) {
        const fns = [...file.functions.values()];
        const size = fs.statSync(path.join(repo, file.path)).size;
        // Bytes inside functions that never ran, counting nested ranges once.
        const unused = fns.filter(f => !f.ran).sort((a, b) => a.start - b.start);
        let unusedBytes = 0, reach = -1;
        for (const f of unused) {
            if (f.end <= reach) continue;
            unusedBytes += f.end - Math.max(f.start, reach);
            reach = f.end;
        }
        rows.push({
            path: file.path, bytes: size, functions: fns.length, functionsRun: fns.filter(f => f.ran).length,
            unusedBytes: Math.min(unusedBytes, size),
            neverRun: unused.filter(f => f.name).map(f => f.name)
        });
    }
    rows.sort((a, b) => b.unusedBytes - a.unusedBytes);
    const tracked = listFiles(repo).filter(rel => /^(app|desktop)\//.test(rel) && !rel.startsWith('desktop/node_modules/') && !/^desktop\/(dist|tests|scripts)/.test(rel));
    const notLoaded = tracked.filter(rel => !loaded.has(rel)).map(rel => ({ path: rel, bytes: fs.statSync(path.join(repo, rel)).size }))
        .sort((a, b) => b.bytes - a.bytes);
    const sum = list => list.reduce((total, item) => total + item.bytes, 0);
    return {
        measuredAt: new Date().toISOString(), mode: manual ? 'manual' : 'automated', steps,
        totals: {
            scriptsRun: rows.length,
            scriptBytes: sum(rows), unusedBytesInRunScripts: rows.reduce((t, r) => t + r.unusedBytes, 0),
            filesLoaded: loaded.size, filesNotLoaded: notLoaded.length, bytesNotLoaded: sum(notLoaded)
        },
        scripts: rows, notLoaded
    };
}

function listFiles(root) {
    const { execFileSync } = require('child_process');
    return execFileSync('git', ['ls-files'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }).split('\n').filter(Boolean);
}

main().catch(error => {
    console.error(error);
    process.exit(1);
});
