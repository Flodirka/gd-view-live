'use strict';

// The user's own platform app registrations. Client IDs are public identifiers;
// the Google client secret is stored only encrypted with safeStorage.
const { safeStorage } = require('electron');
const Store = require('electron-store');

const LOOPBACK_PORT = 17563;
const TWITCH_CALLBACK_PATH = '/auth/twitch';
const GOOGLE_CALLBACK_PATH = '/auth/google';
const TWITCH_REDIRECT_URI = `http://localhost:${LOOPBACK_PORT}${TWITCH_CALLBACK_PATH}`;

const store = new Store({ name: 'gdv-platform-credentials' });

function encryptionAvailable() {
    try {
        return !!(safeStorage && safeStorage.isEncryptionAvailable());
    } catch (_) {
        return false;
    }
}

function cleanId(value) {
    return typeof value === 'string' ? value.trim() : '';
}

function getTwitchClientId() {
    return cleanId(store.get('twitchClientId', ''));
}

function getGoogleClientId() {
    return cleanId(store.get('googleClientId', ''));
}

function getGoogleClientSecret() {
    const encrypted = store.get('googleClientSecret', '');
    if (!encrypted || !encryptionAvailable()) return '';
    try {
        return safeStorage.decryptString(Buffer.from(encrypted, 'base64'));
    } catch (_) {
        return '';
    }
}

function getPublicState() {
    return {
        twitch: { clientId: getTwitchClientId(), redirectUri: TWITCH_REDIRECT_URI },
        google: { clientId: getGoogleClientId(), hasSecret: !!store.get('googleClientSecret', '') },
        encryptionAvailable: encryptionAvailable()
    };
}

// Fields that are absent stay unchanged; an empty string removes the value.
function setCredentials(input) {
    const data = input && typeof input === 'object' ? input : {};
    if (typeof data.twitchClientId === 'string') {
        const id = cleanId(data.twitchClientId);
        if (id) store.set('twitchClientId', id); else store.delete('twitchClientId');
    }
    if (typeof data.googleClientId === 'string') {
        const id = cleanId(data.googleClientId);
        if (id) store.set('googleClientId', id); else store.delete('googleClientId');
    }
    if (typeof data.googleClientSecret === 'string') {
        const secret = data.googleClientSecret.trim();
        if (!secret) {
            store.delete('googleClientSecret');
        } else {
            if (!encryptionAvailable()) return { ok: false, reason: 'encryption_unavailable' };
            store.set('googleClientSecret', safeStorage.encryptString(secret).toString('base64'));
        }
    }
    return { ok: true, state: getPublicState() };
}

module.exports = {
    LOOPBACK_PORT,
    TWITCH_CALLBACK_PATH,
    GOOGLE_CALLBACK_PATH,
    TWITCH_REDIRECT_URI,
    getTwitchClientId,
    getGoogleClientId,
    getGoogleClientSecret,
    getPublicState,
    setCredentials
};
