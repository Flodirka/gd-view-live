'use strict';

// Measures a packaged Windows build the same way every time:
// file sizes, start time until the interface shows its first control, and memory at idle.
// Each run uses a new empty profile, so no channel or sign-in is loaded.
// Usage: node scripts/measure-build.js <dist folder> [runs] [idle seconds]

const fs = require('fs');
const os = require('os');
const path = require('path');
const { _electron } = require('playwright-core');

const dist = path.resolve(process.argv[2] || 'dist');
const runs = Number(process.argv[3]) || 3;
const idleSeconds = Number(process.argv[4]) || 30;
const unpacked = path.join(dist, 'win-unpacked');
const exe = path.join(unpacked, 'GDViewLive.exe');
const MiB = 1024 * 1024;

function folderBytes(dir) {
    let total = 0;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name);
        total += entry.isDirectory() ? folderBytes(full) : fs.statSync(full).size;
    }
    return total;
}

function fileMiB(file) {
    return fs.existsSync(file) ? +(fs.statSync(file).size / MiB).toFixed(1) : null;
}

function median(values) {
    const sorted = [...values].sort((a, b) => a - b);
    return sorted[Math.floor(sorted.length / 2)];
}

async function measureRun() {
    const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'gdvl-measure-'));
    const started = Date.now();
    const app = await _electron.launch({
        executablePath: exe,
        env: { ...process.env, SSAPP_USER_DATA_DIR: profile },
        timeout: 120000
    });
    try {
        const page = await app.firstWindow();
        await page.waitForSelector('#app [data-action]', { timeout: 120000 });
        const startMs = Date.now() - started;
        const userData = await app.evaluate(({ app }) => app.getPath('userData'));
        if (path.resolve(userData) !== path.resolve(profile)) throw new Error('The app did not use the empty profile: ' + userData);
        await new Promise(resolve => setTimeout(resolve, idleSeconds * 1000));
        const metrics = await app.evaluate(({ app }) => app.getAppMetrics());
        const byType = {};
        let workingSet = 0;
        let privateBytes = 0;
        for (const m of metrics) {
            workingSet += m.memory.workingSetSize;
            privateBytes += m.memory.privateBytes || 0;
            byType[m.type] = (byType[m.type] || 0) + 1;
        }
        return {
            startMs,
            processes: metrics.length,
            processTypes: byType,
            workingSetMiB: +(workingSet / 1024).toFixed(1),
            privateMiB: +(privateBytes / 1024).toFixed(1)
        };
    } finally {
        await app.close().catch(() => {});
        fs.rmSync(profile, { recursive: true, force: true });
    }
}

async function main() {
    if (!fs.existsSync(exe)) throw new Error('No packaged app at ' + exe);
    const installer = fs.readdirSync(dist).find(name => /setup.*\.exe$/i.test(name));
    const portable = fs.readdirSync(dist).find(name => /portable.*\.exe$/i.test(name));
    const report = {
        build: dist,
        measuredAt: new Date().toISOString(),
        machine: { cpu: os.cpus()[0].model, cores: os.cpus().length, ramGiB: +(os.totalmem() / 1024 ** 3).toFixed(1), os: os.release() },
        sizes: {
            installerMiB: installer ? fileMiB(path.join(dist, installer)) : null,
            portableMiB: portable ? fileMiB(path.join(dist, portable)) : null,
            unpackedMiB: +(folderBytes(unpacked) / MiB).toFixed(1),
            resourcesMiB: +(folderBytes(path.join(unpacked, 'resources')) / MiB).toFixed(1)
        },
        idleSeconds,
        runs: []
    };
    for (let i = 0; i < runs; i++) {
        report.runs.push(await measureRun());
        console.error(`run ${i + 1}/${runs}: ${JSON.stringify(report.runs[i])}`);
    }
    report.median = {
        startMs: median(report.runs.map(r => r.startMs)),
        processes: median(report.runs.map(r => r.processes)),
        workingSetMiB: median(report.runs.map(r => r.workingSetMiB)),
        privateMiB: median(report.runs.map(r => r.privateMiB))
    };
    console.log(JSON.stringify(report, null, 2));
}

main().catch(error => {
    console.error(error);
    process.exit(1);
});
