'use strict';
// Electron probe: opens each URL in a hidden window, like a Website-mode capture window.
// With no URL it opens one hidden blank window (bare Electron cost).
// Usage: set PROBE_URLS=<url>|<url>, then run: electron electron-probe.js
// (Electron exits at start when it gets two URLs as arguments.)
const { app, BrowserWindow } = require('electron');

const urls = (process.env.PROBE_URLS || '').split('|').filter(a => /^https?:\/\//.test(a));

app.whenReady().then(() => {
    const targets = urls.length ? urls : ['about:blank'];
    for (const url of targets) {
        const win = new BrowserWindow({
            show: false,
            webPreferences: { backgroundThrottling: false, partition: 'persist:probe' }
        });
        win.loadURL(url);
    }
});

app.on('window-all-closed', () => {});
