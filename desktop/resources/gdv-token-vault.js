'use strict';

// Platform OAuth tokens for the Twitch and YouTube WebSocket source pages.
// Tokens rest on disk only as safeStorage ciphertext, one namespace per session
// partition. Without OS encryption they stay in memory for the app session only.
const crypto = require('crypto');
const { ipcMain, safeStorage } = require('electron');
const Store = require('electron-store');

const SECRET_KEYS = Object.freeze([
    'twitchOAuthToken',
    'twitchOAuthRefreshToken',
    'twitchBotOAuthToken',
    'twitchBotOAuthRefreshToken',
    'youtubeOAuthToken',
    'youtubeRefreshToken',
    'kickApiTokens',
    'veloraApiTokens',
    'joystickWsTokens',
    'joystickClientSecret',
    'vpzoneWsTokens'
]);

const TOKEN_PAGE_PATH = /\/sources\/websocket\/(?:twitch|youtube|youtube_auth|kick|velora|joystick|vpzone)\.html$/i;

function isTokenPageUrl(value) {
    try {
        const parsed = new URL(String(value || ''));
        return parsed.protocol === 'file:' && TOKEN_PAGE_PATH.test(decodeURIComponent(parsed.pathname).replace(/\\/g, '/'));
    } catch (_) {
        return false;
    }
}

function createTokenVault({ safeStorage: crypt, store }) {
    const memory = new Map();

    function encryptionAvailable() {
        try {
            return !!(crypt && crypt.isEncryptionAvailable());
        } catch (_) {
            return false;
        }
    }

    function canPersist(namespace) {
        return !!namespace && encryptionAvailable();
    }

    function storeKey(namespace) {
        return 'ns_' + crypto.createHash('sha256').update(String(namespace)).digest('hex');
    }

    function memoryFor(namespace) {
        const id = String(namespace || '');
        if (!memory.has(id)) memory.set(id, {});
        return memory.get(id);
    }

    function load(namespace) {
        if (!canPersist(namespace)) {
            return { values: Object.assign({}, memoryFor(namespace)), persisted: false };
        }
        const encrypted = store.get(storeKey(namespace), {}) || {};
        const values = {};
        SECRET_KEYS.forEach((key) => {
            if (!encrypted[key]) return;
            try {
                values[key] = crypt.decryptString(Buffer.from(encrypted[key], 'base64'));
            } catch (_) {
                // Unreadable after an OS credential change: the user signs in again.
            }
        });
        return { values, persisted: true };
    }

    function remove(namespace, key) {
        if (!SECRET_KEYS.includes(key)) return false;
        delete memoryFor(namespace)[key];
        if (canPersist(namespace)) {
            const id = storeKey(namespace);
            const encrypted = Object.assign({}, store.get(id, {}) || {});
            delete encrypted[key];
            if (Object.keys(encrypted).length) store.set(id, encrypted);
            else store.delete(id);
        }
        return true;
    }

    function set(namespace, key, value) {
        if (!SECRET_KEYS.includes(key)) return false;
        const text = typeof value === 'string' ? value : '';
        if (!text) return remove(namespace, key);
        if (!canPersist(namespace)) {
            memoryFor(namespace)[key] = text;
            return true;
        }
        const id = storeKey(namespace);
        const encrypted = Object.assign({}, store.get(id, {}) || {});
        encrypted[key] = crypt.encryptString(text).toString('base64');
        store.set(id, encrypted);
        return true;
    }

    function seed(namespace, values) {
        Object.keys(values || {}).forEach((key) => set(namespace, key, values[key]));
    }

    // Every stored value of one key, across all partitions.
    function values(key) {
        if (!SECRET_KEYS.includes(key) || !encryptionAvailable()) return [];
        const all = store.store || {};
        const found = [];
        Object.keys(all).forEach((id) => {
            if (!id.startsWith('ns_') || !all[id] || !all[id][key]) return;
            try {
                found.push(crypt.decryptString(Buffer.from(all[id][key], 'base64')));
            } catch (_) { }
        });
        return found;
    }

    return { load, set, remove, seed, values };
}

let defaultVault = null;

function getDefaultVault() {
    if (!defaultVault) defaultVault = createTokenVault({ safeStorage, store: new Store({ name: 'gdv-token-vault' }) });
    return defaultVault;
}

function senderNamespace(event) {
    const url = (event.senderFrame && event.senderFrame.url) || (event.sender && event.sender.getURL && event.sender.getURL());
    if (!isTokenPageUrl(url)) return undefined;
    return (event.sender.session && event.sender.session.storagePath) || null;
}

function register() {
    ipcMain.on('gdv:token-vault:load', (event) => {
        const namespace = senderNamespace(event);
        event.returnValue = namespace === undefined
            ? { values: {}, persisted: false }
            : getDefaultVault().load(namespace);
    });
    ipcMain.on('gdv:token-vault:set', (event, key, value) => {
        const namespace = senderNamespace(event);
        if (namespace !== undefined) getDefaultVault().set(namespace, key, value);
    });
    ipcMain.on('gdv:token-vault:remove', (event, key) => {
        const namespace = senderNamespace(event);
        if (namespace !== undefined) getDefaultVault().remove(namespace, key);
    });
}

module.exports = {
    SECRET_KEYS,
    createTokenVault,
    isTokenPageUrl,
    register,
    seed: (partitionStoragePath, values) => getDefaultVault().seed(partitionStoragePath || null, values),
    load: (partitionStoragePath) => getDefaultVault().load(partitionStoragePath || null),
    values: (key) => getDefaultVault().values(key)
};
