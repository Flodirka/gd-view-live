# Google sign-in service

Google issues and renews access for the GD View Live client only with the client secret. The public app must not contain that secret. This Cloudflare Worker (`gdv-live-google-auth`) adds it.

- `POST /token` accepts the `authorization_code` and `refresh_token` grants of the GD View Live client ID and returns Google's answer.
- It stores nothing and writes no logs. Request logs are off in `wrangler.jsonc`.
- Chat, stream data and Website sessions never pass through it.
- A user's own Google client in **Settings > Platform apps** bypasses it.

## Test

```powershell
node --test services/google-auth/worker.test.mjs
```

## Deploy

Run in this folder, signed in to the Cloudflare account that owns the Worker. The secret is entered in Wrangler's hidden prompt and is stored only in Cloudflare.

```powershell
npx wrangler deploy --var "GOOGLE_CLIENT_ID:$env:GDV_GOOGLE_CLIENT_ID"
```

```powershell
npx wrangler secret put GOOGLE_CLIENT_SECRET
```

Without the secret the service answers `503 not_configured`. App builds read the service address from `GDV_GOOGLE_TOKEN_SERVICE` (`https://<worker address>/token`).
