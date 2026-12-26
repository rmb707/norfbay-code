# NorfBay Link Relay

Cloudflare Worker and SQLite-class Durable Object that relays encrypted messages between a person's NB Code computers (`/v1/host`) and browsers (`/v1/guest`).

## What it does

- Verifies the OIDC ID token (`RS256` or `ES256` only, via WebCrypto) in the Worker **before** reaching a Durable Object. JWKS keys are cached for at most 1 hour and refreshed at most once a minute for an unknown `kid`.
- Checks `Origin` before authentication (`/v1/guest` allows only `ALLOWED_ORIGINS` for browsers; `/v1/host` rejects any `Origin` header).
- Routes each account to its own SQLite-class Durable Object (`AccountRelay`) named `SHA-256(iss + "\n" + sub)`.
- Uses the WebSocket Hibernation API (`acceptWebSocket`, `setWebSocketAutoResponse` for `"ping"` → `"pong"`, and `serializeAttachment` under 2 KiB per socket). Writes no application data to storage and logs no tokens, sessions, host names, or messages.
- Enforces token expiry (`4401`) and the 10-second `hello` deadline (`4408`) with Durable Object alarms, plus per-account limits (128 KiB/message, 10 hosts, 20 guests, 40 sessions).

Protocol contract: [docs/link.md](../../docs/link.md).

## Test locally

```bash
cd apps/relay
npm install
npm run typecheck
npm run dry-run
npm test
```

To run the same Worker locally for browser or daemon integration tests (uses `esbuild` + Miniflare with isolated temporary state, prints one `ws://127.0.0.1:<port>` line when ready):

```bash
OIDC_ISSUER=http://127.0.0.1:9000 \
OIDC_JWKS_URI=http://127.0.0.1:9000/jwks \
OIDC_CLIENT_ID=405438044854812684 \
ALLOWED_ORIGINS=http://127.0.0.1:5177 \
node apps/relay/local.mjs 8787
```

Pass `0` as the port (or `PORT=0`) to bind a free loopback port. If `OIDC_JWKS_URI` is omitted when `OIDC_ISSUER` is overridden, the Worker discovers `jwks_uri` from `${OIDC_ISSUER}/.well-known/openid-configuration`.

## Deploy

The relay is not deployed automatically. When the owner is ready:

1. Check `vars` in [`wrangler.jsonc`](wrangler.jsonc) (`OIDC_ISSUER`, `OIDC_JWKS_URI`, `OIDC_CLIENT_ID`, `ALLOWED_ORIGINS`).
2. Sign in and deploy from `apps/relay`:
   ```bash
   cd apps/relay
   npx wrangler login
   npx wrangler deploy
   ```
3. Attach the custom domain `link.norfbay.ai` to the `nb-link-relay` Worker in the Cloudflare dashboard (or add a `routes` entry with `custom_domain: true` in `wrangler.jsonc`).
4. Then offer the sign-in: set `OFFERED` in `crates/nb-daemon/src/account.rs` and `LINK_OFFERED` in `apps/web/src/link/auth.ts`, deploy `code.norfbay.ai` and release NB Code. Until then neither shows it.

Pings are answered without waking the Durable Object, and nothing but its alarm is written, so an idle connection costs almost nothing. See Cloudflare's [pricing](https://developers.cloudflare.com/durable-objects/platform/pricing/).
