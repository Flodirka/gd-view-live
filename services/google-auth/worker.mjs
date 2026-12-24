// Token exchange for the official GD View Live Google client. Google asks for
// the client secret on every exchange and refresh. The secret stays here, so
// the app ships only the public client ID. Nothing is stored or logged.
const TOKEN_ADDRESS = "https://oauth2.googleapis.com/token";
const BODY_LIMIT = 8192;
const GRANTS = {
    authorization_code: ["code", "redirect_uri", "code_verifier"],
    refresh_token: ["refresh_token"],
};
const HEADERS = { "content-type": "application/json", "cache-control": "no-store" };

const refuse = (status, error) => new Response(JSON.stringify({ error }), { status, headers: HEADERS });

export default {
    async fetch(request, env) {
        if (new URL(request.url).pathname !== "/token") return refuse(404, "not_found");
        if (request.method !== "POST") return refuse(405, "method_not_allowed");
        if (!env.GOOGLE_CLIENT_ID || !env.GOOGLE_CLIENT_SECRET) return refuse(503, "not_configured");
        // Without a declared length the body size is unknown until it is read.
        if (!(Number(request.headers.get("content-length")) <= BODY_LIMIT)) return refuse(413, "too_large");

        const body = await request.text();
        if (body.length > BODY_LIMIT) return refuse(413, "too_large");
        const form = new URLSearchParams(body);
        const grant = form.get("grant_type");
        if (!Object.hasOwn(GRANTS, grant)) return refuse(400, "unsupported_grant_type");
        // The secret serves this one client only.
        if (form.get("client_id") !== env.GOOGLE_CLIENT_ID) return refuse(400, "invalid_client");

        const fields = new URLSearchParams({
            grant_type: grant,
            client_id: env.GOOGLE_CLIENT_ID,
            client_secret: env.GOOGLE_CLIENT_SECRET,
        });
        for (const name of GRANTS[grant]) {
            const value = form.get(name);
            if (!value) return refuse(400, "invalid_request");
            fields.set(name, value);
        }
        try {
            const answer = await fetch(TOKEN_ADDRESS, { method: "POST", body: fields });
            return new Response(await answer.text(), { status: answer.status, headers: HEADERS });
        } catch {
            return refuse(502, "temporarily_unavailable");
        }
    },
};
