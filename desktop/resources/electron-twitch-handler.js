const crypto = require('crypto');
const http = require('http');
const { clipboard, dialog, ipcMain, shell } = require('electron');
const credentials = require('./gdv-platform-credentials');

// Twitch sign-in with the user's own Twitch app (Public client, implicit grant).
// The browser returns to http://localhost:17563/auth/twitch, which must match the app registration exactly.
const LOOPBACK_HOST = '127.0.0.1';
const DEFAULT_TIMEOUT_MS = 5 * 60 * 1000;
const MISSING_CLIENT_ID_MESSAGE = 'Add your Twitch client ID in Settings → Integrations & API → Platform apps.';

let activeSession = null;

function buildTwitchAuthUrl({ clientId, scopes, redirectUri, state }) {
    const scopeString = Array.isArray(scopes) ? scopes.join(' ') : String(scopes || '');
    return 'https://id.twitch.tv/oauth2/authorize' +
        `?response_type=token` +
        `&client_id=${encodeURIComponent(clientId || '')}` +
        `&redirect_uri=${encodeURIComponent(redirectUri || '')}` +
        `&scope=${encodeURIComponent(scopeString)}` +
        `&state=${encodeURIComponent(state || '')}`;
}

function landingPage() {
    return `<!DOCTYPE html>
<html>
<head>
    <meta charset="utf-8">
    <title>GD View Live · Twitch sign-in</title>
    <style>
        body { font: 400 14px/1.5 Inter, 'Segoe UI', sans-serif; display: flex; justify-content: center;
               align-items: center; height: 100vh; margin: 0; background: #110e16; color: #faf1cc; }
        main { text-align: center; padding: 40px; max-width: 420px; }
        h1 { font-size: 19px; font-weight: 650; margin: 0 0 8px; }
        p { color: #c9bd9a; margin: 0; }
        .ok { color: #8fd6b6; }
        .error { color: #ee8389; }
    </style>
</head>
<body>
    <main>
        <h1>GD View Live</h1>
        <p id="status">Finishing Twitch sign-in…</p>
    </main>
    <script>
        (function () {
            var status = document.getElementById('status');
            var hash = new URLSearchParams(window.location.hash.substring(1));
            var query = new URLSearchParams(window.location.search);
            var data = {
                access_token: hash.get('access_token'),
                token_type: hash.get('token_type'),
                scope: hash.get('scope'),
                state: hash.get('state') || query.get('state'),
                error: hash.get('error') || query.get('error'),
                error_description: hash.get('error_description') || query.get('error_description')
            };
            function show(text, cls) { status.textContent = text; status.className = cls; }
            if (!data.access_token && !data.error) {
                show('Twitch returned no sign-in result. Try again from GD View Live.', 'error');
                return;
            }
            fetch('/token', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(data) })
                .then(function (r) { return r.json(); })
                .then(function (r) {
                    if (data.error || !r.ok) {
                        show('Sign-in failed: ' + (data.error_description || data.error || r.error || 'unknown error'), 'error');
                    } else {
                        show('Signed in. You can close this tab and return to GD View Live.', 'ok');
                    }
                })
                .catch(function (e) { show('Sign-in failed: ' + e.message, 'error'); });
        })();
    </script>
</body>
</html>`;
}

function readBody(req, limit) {
    return new Promise((resolve, reject) => {
        let body = '';
        req.on('data', chunk => {
            body += chunk;
            if (body.length > limit) { req.destroy(); reject(new Error('Body too large')); }
        });
        req.on('end', () => resolve(body));
        req.on('error', reject);
    });
}

function runTwitchLoopbackOAuthSession(payload = {}, dependencies = {}) {
    const openExternal = dependencies.openExternal || ((url) => shell.openExternal(url, { activate: true }));
    const clientId = dependencies.clientId !== undefined ? dependencies.clientId : credentials.getTwitchClientId();
    const port = dependencies.port || credentials.LOOPBACK_PORT;
    return new Promise((resolve, reject) => {
        if (!clientId) {
            reject(new Error(MISSING_CLIENT_ID_MESSAGE));
            return;
        }
        const stateParam = payload.state || crypto.randomBytes(16).toString('hex');
        const redirectUri = `http://localhost:${port}${credentials.TWITCH_CALLBACK_PATH}`;
        let settled = false;
        let server = null;
        let timeoutId = null;
        const session = {};

        const cleanup = () => {
            if (timeoutId) clearTimeout(timeoutId);
            timeoutId = null;
            if (server) { try { server.close(); } catch (_) { } }
            server = null;
            if (activeSession === session) activeSession = null;
        };
        const complete = (result) => { if (settled) return; settled = true; cleanup(); resolve(result); };
        const fail = (error) => { if (settled) return; settled = true; cleanup(); reject(error); };
        session.fail = fail;
        activeSession = session;

        server = http.createServer(async (req, res) => {
            const parsed = new URL(req.url || '/', `http://${LOOPBACK_HOST}`);
            if (req.method === 'POST' && parsed.pathname === '/token') {
                let data;
                try {
                    data = JSON.parse(await readBody(req, 65536));
                } catch (_) {
                    res.writeHead(400, { 'Content-Type': 'application/json' });
                    res.end(JSON.stringify({ ok: false, error: 'invalid_request' }));
                    return;
                }
                const stateOk = String(data.state || '') === String(stateParam);
                res.writeHead(200, { 'Content-Type': 'application/json' });
                if (data.error) {
                    res.end(JSON.stringify({ ok: false, error: data.error }));
                    fail(new Error(data.error_description || data.error));
                } else if (!stateOk) {
                    res.end(JSON.stringify({ ok: false, error: 'state_mismatch' }));
                    fail(new Error('Twitch sign-in state did not match. Start the sign-in again.'));
                } else if (data.access_token) {
                    res.end(JSON.stringify({ ok: true }));
                    complete({
                        success: true,
                        access_token: data.access_token,
                        refresh_token: null,
                        expires_in: null,
                        token_type: data.token_type || 'bearer',
                        state: data.state,
                        scope: data.scope || null,
                        client_id: clientId,
                        purpose: payload.purpose || null
                    });
                } else {
                    res.end(JSON.stringify({ ok: false, error: 'no_token' }));
                }
                return;
            }
            if (req.method === 'GET' && parsed.pathname === credentials.TWITCH_CALLBACK_PATH) {
                res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
                res.end(landingPage());
                return;
            }
            res.writeHead(404, { 'Content-Type': 'text/plain' });
            res.end('Not found');
        });

        server.once('error', (err) => {
            if (err && err.code === 'EADDRINUSE') {
                dialog.showMessageBox({
                    type: 'error',
                    title: 'Twitch sign-in',
                    message: `Port ${port} is in use`,
                    detail: `Twitch sign-in needs port ${port} on this computer. Close the program that uses it and try again.`,
                    buttons: ['OK']
                }).catch(() => {});
            }
            fail(err);
        });

        server.listen(port, LOOPBACK_HOST, async () => {
            const authUrl = buildTwitchAuthUrl({ clientId, scopes: payload.scopes, redirectUri, state: stateParam });
            try {
                if (payload.purpose === 'bot' && payload.launchMode === 'copy') {
                    await clipboard.writeText(authUrl);
                    dialog.showMessageBox({
                        type: 'info',
                        title: 'Connect Twitch bot account',
                        message: 'Sign-in link copied',
                        detail: 'Paste the link into a browser profile signed in as the bot account. The link expires in five minutes.',
                        buttons: ['OK']
                    }).catch(() => {});
                } else {
                    await openExternal(authUrl);
                }
            } catch (error) {
                fail(error);
            }
        });

        const timeoutMs = Number.isFinite(payload.timeoutMs) ? payload.timeoutMs : DEFAULT_TIMEOUT_MS;
        timeoutId = setTimeout(() => fail(new Error('Twitch sign-in timed out.')), timeoutMs);
    });
}

function setupTwitchOAuthHandler() {
    if (ipcMain.listenerCount('twitch-oauth') > 0) {
        return;
    }
    ipcMain.handle('twitch-oauth', async (_event, payload = {}) => {
        if (activeSession && typeof activeSession.fail === 'function') {
            activeSession.fail(new Error('A new Twitch sign-in replaced the previous one.'));
        }
        return runTwitchLoopbackOAuthSession(payload);
    });
}

module.exports = {
    setupTwitchOAuthHandler,
    buildTwitchAuthUrl,
    runTwitchLoopbackOAuthSession
};
