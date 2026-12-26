import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import test from "node:test";
import v8 from "node:v8";
import { build } from "esbuild";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { startTestIssuer } from "./issuer.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const RELAY_DIR = resolve(HERE, "..");

async function loadBundledModule(entryRelPath, stubCloudflare = false) {
  const plugins = stubCloudflare
    ? [
        {
          name: "stub-cloudflare-workers",
          setup(b) {
            b.onResolve({ filter: /^cloudflare:workers$/ }, () => ({
              path: "cloudflare:workers",
              namespace: "cf-stub",
            }));
            b.onLoad({ filter: /.*/, namespace: "cf-stub" }, () => ({
              contents: `export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }`,
              loader: "js",
            }));
          },
        },
      ]
    : [];

  const result = await build({
    entryPoints: [resolve(RELAY_DIR, entryRelPath)],
    bundle: true,
    format: "esm",
    target: "es2022",
    platform: "neutral",
    mainFields: ["module", "main"],
    plugins,
    write: false,
  });
  const encoded = Buffer.from(result.outputFiles[0].text, "utf8").toString("base64");
  return import(`data:text/javascript;base64,${encoded}`);
}

class FakeWebSocket {
  constructor() {
    this.attachment = null;
    this.sent = [];
    this.closed = null;
  }
  accept() {}
  serializeAttachment(value) {
    // Round-trip through V8 structured clone just like workerd does, and enforce the 2 KiB budget.
    const buf = v8.serialize(value);
    assert.ok(buf.byteLength <= 2048, `attachment exceeded 2 KiB: ${buf.byteLength} bytes`);
    this.attachment = v8.deserialize(buf);
  }
  deserializeAttachment() {
    return this.attachment;
  }
  send(data) {
    this.sent.push(data);
  }
  close(code, reason) {
    this.closed = { code, reason };
  }
}

test("JWKS cache honors 1-hour TTL and 1-minute cooldown for unknown kid", async () => {
  const issuer = await startTestIssuer();
  try {
    const auth = await loadBundledModule("src/auth.ts");
    const cache = new auth.JwksCache();
    let fakeNow = Date.now();
    const opts = () => ({
      issuer: issuer.issuerUrl,
      jwksUri: issuer.jwksUri,
      clientId: "test-client",
      cache,
      now: () => fakeNow,
    });

    const tok1 = issuer.signJwt({ sub: "u1", iat: Math.floor(fakeNow / 1000), exp: Math.floor(fakeNow / 1000) + 7200 });
    const res1 = await auth.verifyIdToken(tok1, opts());
    assert.equal(res1?.sub, "u1");
    assert.equal(issuer.jwksRequests, 1);

    // Repeat call within 1 hour uses cache without re-fetching.
    fakeNow += 30_000;
    assert.equal((await auth.verifyIdToken(tok1, opts()))?.sub, "u1");
    assert.equal(issuer.jwksRequests, 1);

    // Unknown kid within 1 minute of last fetch does NOT re-fetch JWKS.
    issuer.publishSecondRsaKey();
    const tok2 = issuer.signJwt(
      { sub: "u1", iat: Math.floor(fakeNow / 1000), exp: Math.floor(fakeNow / 1000) + 7200 },
      { alg: "RS256", key: "rsa-2" },
    );
    assert.equal(await auth.verifyIdToken(tok2, opts()), null);
    assert.equal(issuer.jwksRequests, 1);

    // Once 1 minute has elapsed, unknown kid triggers exactly one refresh and succeeds.
    fakeNow += 31_000;
    assert.equal((await auth.verifyIdToken(tok2, opts()))?.sub, "u1");
    assert.equal(issuer.jwksRequests, 2);

    // Another unknown kid right away is rate-limited again.
    const tokUnknown = issuer.signJwt(
      { sub: "u1", iat: Math.floor(fakeNow / 1000), exp: Math.floor(fakeNow / 1000) + 7200 },
      { alg: "RS256", kid: "never-existed" },
    );
    assert.equal(await auth.verifyIdToken(tokUnknown, opts()), null);
    assert.equal(issuer.jwksRequests, 2);

    // After 1 hour, cache expires and refreshes automatically.
    fakeNow += 60 * 60 * 1000;
    assert.equal((await auth.verifyIdToken(tok2, opts()))?.sub, "u1");
    assert.equal(issuer.jwksRequests, 3);
  } finally {
    await issuer.close();
  }
});

test("a sign-in service that is down is asked again after a pause, and no good token counts as bad", async () => {
  const issuer = await startTestIssuer();
  try {
    const auth = await loadBundledModule("src/auth.ts");
    const cache = new auth.JwksCache();
    let now = Date.now();
    const verify = () => {
      const token = issuer.signJwt({ sub: "u1", iat: Math.floor(now / 1000), exp: Math.floor(now / 1000) + 7200 });
      return auth.verifyIdToken(token, { issuer: issuer.issuerUrl, jwksUri: issuer.jwksUri, clientId: "test-client", cache, now: () => now });
    };
    issuer.down = true;
    await assert.rejects(verify, auth.KeysUnavailable);
    await assert.rejects(verify, auth.KeysUnavailable);
    assert.equal(issuer.jwksRequests, 1);
    issuer.down = false;
    now += 11_000;
    assert.equal((await verify())?.sub, "u1");

    // An hour later it is down again, and only then does it matter.
    issuer.down = true;
    now += 30 * 60_000;
    assert.equal((await verify())?.sub, "u1");
    now += 31 * 60_000;
    await assert.rejects(verify, auth.KeysUnavailable);
    issuer.down = false;
    now += 11_000;
    assert.equal((await verify())?.sub, "u1");
  } finally {
    await issuer.close();
  }
});

test("Worker verifies token and origin BEFORE ever touching the Durable Object", async () => {
  const issuer = await startTestIssuer();
  const prevWebSocketPair = globalThis.WebSocketPair;
  globalThis.WebSocketPair = class {
    constructor() {
      const a = new FakeWebSocket();
      const b = new FakeWebSocket();
      this[0] = a;
      this[1] = b;
    }
  };
  const prevResponse = globalThis.Response;
  globalThis.Response = class extends prevResponse {
    constructor(body, init = {}) {
      const { status, webSocket, ...rest } = init;
      super(body, { ...rest, status: status === 101 ? 200 : status });
      this.upgradeStatus = status;
      this.webSocket = webSocket;
    }
  };

  try {
    const mod = await loadBundledModule("src/index.ts", true);
    let doTouched = 0;
    let forwardedRequest = null;
    const env = {
      OIDC_ISSUER: issuer.issuerUrl,
      OIDC_JWKS_URI: issuer.jwksUri,
      OIDC_CLIENT_ID: "test-client",
      ALLOWED_ORIGINS: "https://code.norfbay.ai",
      ACCOUNT_RELAY: {
        idFromName(name) {
          doTouched++;
          return { name };
        },
        get(id) {
          doTouched++;
          return {
            async fetch(req) {
              forwardedRequest = { id, req };
              return new prevResponse("ok", { status: 200 });
            },
          };
        },
      },
    };

    const badCases = [
      // Host with Origin header -> 4403 before DO
      new Request("https://link.norfbay.ai/v1/host", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://code.norfbay.ai",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${issuer.signJwt()}`,
        },
      }),
      // Guest with wrong Origin -> 4403 before DO
      new Request("https://link.norfbay.ai/v1/guest", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://evil.example",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${issuer.signJwt()}`,
        },
      }),
      // Expired token -> 4401 before DO
      new Request("https://link.norfbay.ai/v1/guest", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://code.norfbay.ai",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${issuer.signJwt({ exp: Math.floor(Date.now() / 1000) - 10, iat: Math.floor(Date.now() / 1000) - 60 })}`,
        },
      }),
      // alg: none -> 4401 before DO
      new Request("https://link.norfbay.ai/v1/guest", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://code.norfbay.ai",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${issuer.signJwt({}, { alg: "none", sig: "" })}`,
        },
      }),
      // HS256 with public key -> 4401 before DO
      new Request("https://link.norfbay.ai/v1/guest", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://code.norfbay.ai",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${issuer.signJwt({}, { alg: "HS256", hmacSecret: issuer.rsaPubPem })}`,
        },
      }),
    ];

    for (const req of badCases) {
      await mod.default.fetch(req, env);
    }
    assert.equal(doTouched, 0, "Durable Object must not be touched on rejected origin or token");

    // Valid token reaches DO, with SHA-256(iss + "\n" + sub) name and without raw token in headers.
    const validToken = issuer.signJwt({ sub: "acct-42" });
    await mod.default.fetch(
      new Request("https://link.norfbay.ai/v1/guest", {
        headers: {
          Upgrade: "websocket",
          Origin: "https://code.norfbay.ai",
          "Sec-WebSocket-Protocol": `nb-link.1, token.${validToken}`,
        },
      }),
      env,
    );
    assert.equal(doTouched, 2);
    assert.ok(forwardedRequest);
    const { accountObjectName } = await loadBundledModule("src/auth.ts");
    assert.equal(forwardedRequest.id.name, await accountObjectName(issuer.issuerUrl, "acct-42"));
    assert.equal(forwardedRequest.req.headers.get("sec-websocket-protocol"), null);
    assert.equal(forwardedRequest.req.headers.get("x-relay-role"), "guest");
  } finally {
    globalThis.WebSocketPair = prevWebSocketPair;
    globalThis.Response = prevResponse;
    await issuer.close();
  }
});

test("AccountRelay routes sessions after hibernation using serializeAttachment only and stays under 2 KiB at 40 sessions", async () => {
  const prevPair = globalThis.WebSocketRequestResponsePair;
  globalThis.WebSocketRequestResponsePair = class {
    constructor(request, response) {
      this.request = request;
      this.response = response;
    }
  };

  try {
    const { AccountRelay, MAX_SESSIONS } = await loadBundledModule("src/relay.ts", true);

    const sockets = [];
    let storageWrites = 0;
    let alarmAt = null;
    let autoResponse = null;

    const ctx = {
      setWebSocketAutoResponse(pair) {
        autoResponse = pair;
      },
      acceptWebSocket(ws) {
        sockets.push(ws);
      },
      getWebSockets() {
        return sockets.filter((s) => !s.closed);
      },
      storage: {
        async getAlarm() {
          return alarmAt;
        },
        async setAlarm(ms) {
          alarmAt = ms;
        },
        async deleteAlarm() {
          alarmAt = null;
        },
        put() {
          storageWrites++;
          throw new Error("storage.put must never be called");
        },
        sql: {
          exec() {
            storageWrites++;
            throw new Error("storage.sql.exec must never be called");
          },
        },
      },
    };

    const expMs = Date.now() + 60_000;
    const hostWs = new FakeWebSocket();
    hostWs.serializeAttachment({ r: "h", e: expMs, d: Date.now() + 10_000, i: null, n: null, s: new Uint8Array(0) });
    const guestWs = new FakeWebSocket();
    guestWs.serializeAttachment({ r: "g", e: expMs, s: new Uint8Array(0) });
    sockets.push(hostWs, guestWs);

    // Instance 1: host greets with a 60-emoji name (worst-case UTF-8/UTF-16 length) and guest opens all 40 sessions.
    const relayBefore = new AccountRelay(ctx, {});
    assert.equal(autoResponse?.request, "ping");
    assert.equal(autoResponse?.response, "pong");

    const hostId = "oWGVCEh8ihxlC2VK6IDMOdVdn-2Xc56y6Mv_uM9hfGY";
    const emojiName = "🦊".repeat(60);
    await relayBefore.webSocketMessage(
      hostWs,
      JSON.stringify({ t: "hello", host: hostId, name: emojiName }),
    );

    const sessionIds = [];
    for (let i = 0; i < MAX_SESSIONS; i++) {
      guestWs.sent.length = 0;
      await relayBefore.webSocketMessage(guestWs, JSON.stringify({ t: "open", host: hostId }));
      const reply = JSON.parse(guestWs.sent.at(-1));
      assert.equal(reply.t, "opened");
      sessionIds.push(reply.session);
    }

    // Check serialized attachment size on BOTH host and guest at maximum 40 sessions.
    const hostBytes = v8.serialize(hostWs.deserializeAttachment()).byteLength;
    const guestBytes = v8.serialize(guestWs.deserializeAttachment()).byteLength;
    assert.ok(hostBytes <= 2048, `host attachment with 40 sessions and 60 emoji was ${hostBytes} bytes`);
    assert.ok(guestBytes <= 2048, `guest attachment with 40 sessions was ${guestBytes} bytes`);
    assert.equal(storageWrites, 0);

    // Simulate full hibernation: discard relayBefore and construct a brand-new AccountRelay with empty memory.
    const relayAfter = new AccountRelay(ctx, {});

    // Every session still routes both ways after waking from hibernation.
    hostWs.sent.length = 0;
    guestWs.sent.length = 0;
    const sidBytes = Buffer.from(sessionIds[39], "hex");
    const g2h = Buffer.concat([sidBytes, Buffer.from("hello-after-wake")]);
    await relayAfter.webSocketMessage(guestWs, g2h.buffer.slice(g2h.byteOffset, g2h.byteOffset + g2h.byteLength));
    assert.equal(hostWs.sent.length, 1);
    assert.deepEqual(Buffer.from(hostWs.sent[0]), g2h);

    const h2g = Buffer.concat([sidBytes, Buffer.from("reply-after-wake")]);
    await relayAfter.webSocketMessage(hostWs, h2g.buffer.slice(h2g.byteOffset, h2g.byteOffset + h2g.byteLength));
    assert.equal(guestWs.sent.length, 1);
    assert.deepEqual(Buffer.from(guestWs.sent[0]), h2g);

    // 41st open after wake still enforces the 40-session limit.
    guestWs.sent.length = 0;
    await relayAfter.webSocketMessage(guestWs, JSON.stringify({ t: "open", host: hostId }));
    assert.deepEqual(JSON.parse(guestWs.sent.at(-1)), { t: "error", code: "too_many" });

    // Closing one session after wake cleans up both attachments and notifies the peer.
    hostWs.sent.length = 0;
    await relayAfter.webSocketMessage(guestWs, JSON.stringify({ t: "close", session: sessionIds[0] }));
    assert.deepEqual(JSON.parse(hostWs.sent.at(-1)), { t: "close", session: sessionIds[0] });
    assert.equal(hostWs.deserializeAttachment().s.byteLength, 39 * 16);
    assert.equal(guestWs.deserializeAttachment().s.byteLength, 39 * 16);
    assert.equal(storageWrites, 0);
  } finally {
    globalThis.WebSocketRequestResponsePair = prevPair;
  }
});
