'use strict';

// Facebook, Instagram and Velora API sign-in and media upload ran through Social Stream
// Ninja's hosted services. The app does not use them, so these IPC channels answer with
// an error the source page can show. Classic capture for these platforms needs no sign-in.
const { ipcMain } = require('electron');

const SIGN_IN_UNAVAILABLE = 'Hosted sign-in is not available. Use classic capture for this platform.';
const UPLOAD_UNAVAILABLE = 'Hosted upload is not available. Use the local media library.';

let registered = false;

function setupHostedServiceHandlers() {
    if (registered) return;
    registered = true;
    ['facebook-oauth', 'facebook-oauth-exchange', 'instagram-oauth', 'velora-oauth'].forEach((channel) => {
        ipcMain.handle(channel, async () => {
            throw new Error(SIGN_IN_UNAVAILABLE);
        });
    });
    ipcMain.handle('instagram-oauth-cancel', async () => ({ ok: true }));
    ipcMain.handle('media-upload', async () => {
        throw new Error(UPLOAD_UNAVAILABLE);
    });
}

module.exports = { setupHostedServiceHandlers, SIGN_IN_UNAVAILABLE, UPLOAD_UNAVAILABLE };
