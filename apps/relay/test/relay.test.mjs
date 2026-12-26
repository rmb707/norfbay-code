import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { dirname, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { startLocalRelay } from "../local.mjs";
import { startTestIssuer } from "./issuer.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const RELAY_DIR = resolve(HERE, "..");
const CLIENT_ID = "test-client";
const ALLOWED_ORIGIN = "http://127.0.0.1:5177";
const SECOND_ALLOWED_ORIGIN = "https://code.norfbay.ai";

function connectWs(url, { protocols, origin } = {}) {
  const options = {};
  if (protocols !== undefined) options.protocols = protocols;
  if (origin !== undefined) options.headers = { Origin: origin };
  const ws = new WebSocket(url, options);
  ws.binaryType = "arraybuffer";

  const queue = [];
  const waiters = [];
  let opened = false;
  let closedInfo = null;
  let resolveOpen;
  let rejectOpen;
  let resolveClose;

  const openPromise = new Promise((res, rej) => {
    resolveOpen = res;
    rejectOpen = rej;
  });
  const closePromise = new Promise((res) => {
    resolveClose = res;
  });

  ws.addEventListener("open", () => {
    opened = true;
    resolveOpen();
  });

  ws.addEventListener("message", (ev) => {
    const item =
      typeof ev.data === "string"
        ? { kind: "text", data: ev.data }
        : { kind: "binary", data: Buffer.from(ev.data) };
    if (waiters.length > 0) {
      waiters.shift().resolve(item);
    } else {
      queue.push(item);
    }
  });

  ws.addEventListener("close", (ev) => {
    closedInfo = { code: ev.code, reason: ev.reason };
    if (!opened) {
      rejectOpen(Object.assign(new Error(`closed before open: ${ev.code}`), closedInfo));
    }
    while (waiters.length > 0) {
      waiters.shift().reject(Object.assign(new Error(`socket closed: ${ev.code}`), closedInfo));
    }
    resolveClose(closedInfo);
  });

  ws.addEventListener("error", () => {
    // Close event always follows and reports the close code.
  });

  const client = {
    ws,
    openPromise,
    closePromise,
    async waitOpen() {
      await openPromise;
      return client;
    },
    async nextRaw(timeoutMs = 5000) {
      if (queue.length > 0) return queue.shift();
      if (closedInfo) {
        throw Object.assign(new Error(`socket already closed: ${closedInfo.code}`), closedInfo);
      }
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          const idx = waiters.indexOf(entry);
          if (idx >= 0) waiters.splice(idx, 1);
          reject(new Error(`timed out waiting for message after ${timeoutMs} ms`));
        }, timeoutMs);
        const entry = {
          resolve(val) {
            clearTimeout(timer);
            resolve(val);
          },
          reject(err) {
            clearTimeout(timer);
            reject(err);
          },
        };
        waiters.push(entry);
      });
    },
    async nextJson(timeoutMs = 5000) {
      const msg = await client.nextRaw(timeoutMs);
      assert.equal(msg.kind, "text", `expected text JSON message, got ${msg.kind}`);
      return JSON.parse(msg.data);
    },
    async nextBinary(timeoutMs = 5000) {
      const msg = await client.nextRaw(timeoutMs);
      assert.equal(msg.kind, "binary", `expected binary message, got ${msg.kind}: ${msg.data}`);
      return msg.data;
    },
    async expectNoMessage(ms = 150) {
      if (queue.length > 0) {
        assert.fail(`unexpected message already queued: ${JSON.stringify(queue[0])}`);
      }
      await new Promise((res) => setTimeout(res, ms));
      if (queue.length > 0) {
        assert.fail(`unexpected message received: ${JSON.stringify(queue[0])}`);
      }
    },
    async expectClose(expectedCode, timeoutMs = 5000) {
      const result = await Promise.race([
        closePromise,
        new Promise((_, reject) =>
          setTimeout(() => reject(new Error(`timed out waiting for close ${expectedCode}`)), timeoutMs),
        ),
      ]);
      assert.equal(result.code, expectedCode, `expected close code ${expectedCode}, got ${result.code} (${result.reason})`);
      return result;
    },
    sendJson(obj) {
      ws.send(JSON.stringify(obj));
    },
    send(data) {
      ws.send(data);
    },
    async close() {
      if (!closedInfo) {
        try {
          ws.close(1000, "done");
        } catch {}
        await Promise.race([closePromise, new Promise((res) => setTimeout(res, 1000))]);
      }
    },
  };
  return client;
}

function makeHostId() {
  return randomBytes(32).toString("base64url");
}

function spawnLocalCli({ issuerUrl, jwksUri, clientId, allowedOrigins }) {
  return new Promise((resolveReady, rejectReady) => {
    const child = spawn(process.execPath, [resolve(RELAY_DIR, "local.mjs"), "0"], {
      cwd: RELAY_DIR,
      stdio: ["ignore", "pipe", "pipe"],
      env: {
        ...process.env,
        OIDC_ISSUER: issuerUrl,
        OIDC_JWKS_URI: jwksUri,
        OIDC_CLIENT_ID: clientId,
        ALLOWED_ORIGINS: allowedOrigins,
      },
    });

    let stdout = "";
    let stderr = "";
    let settled = false;

    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        child.kill("SIGKILL");
        rejectReady(new Error(`local.mjs timed out; stdout=${stdout} stderr=${stderr}`));
      }
    }, 15_000);

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");

    child.stdout.on("data", (chunk) => {
      stdout += chunk;
      if (!settled && stdout.includes("\n")) {
        settled = true;
        clearTimeout(timer);
        const firstLine = stdout.split("\n")[0].trim();
        resolveReady({
          wsUrl: firstLine,
          get stdout() {
            return stdout;
          },
          get stderr() {
            return stderr;
          },
          async stop() {
            if (child.exitCode === null && child.signalCode === null) {
              const exited = new Promise((res) => child.once("exit", res));
              child.kill("SIGTERM");
              await Promise.race([exited, new Promise((res) => setTimeout(res, 3000))]);
              if (child.exitCode === null && child.signalCode === null) {
                child.kill("SIGKILL");
              }
            }
          },
        });
      }
    });

    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });

    child.once("exit", (code) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        rejectReady(new Error(`local.mjs exited early (${code}); stdout=${stdout} stderr=${stderr}`));
      }
    });
  });
}

test("relay end-to-end suite against running local.mjs", async (t) => {
  const issuer = await startTestIssuer();
  const proc = await spawnLocalCli({
    issuerUrl: issuer.issuerUrl,
    jwksUri: issuer.jwksUri,
    clientId: CLIENT_ID,
    allowedOrigins: `${ALLOWED_ORIGIN}, ${SECOND_ALLOWED_ORIGIN}`,
  });

  const sensitiveTokens = [];
  const sensitiveMarkers = ["SECRET_HOST_NAME_7731", "SECRET_G2H_PAYLOAD_8842", "SECRET_H2G_PAYLOAD_9953"];
  const sensitiveSessions = [];

  const trackToken = (tok) => {
    sensitiveTokens.push(tok);
    return tok;
  };

  assert.match(proc.wsUrl, /^ws:\/\/127\.0\.0\.1:\d+$/);
  const hostEndpoint = `${proc.wsUrl}/v1/host`;
  const guestEndpoint = `${proc.wsUrl}/v1/guest`;
  const httpBase = proc.wsUrl.replace(/^ws:/, "http:");

  try {
    await t.test("HTTP checks: /health, unknown path, wrong method, non-upgrade", async () => {
      const health = await fetch(`${httpBase}/health`);
      assert.equal(health.status, 200);
      assert.equal(await health.text(), "ok\n");

      assert.equal((await fetch(`${httpBase}/unknown`)).status, 404);
      assert.equal((await fetch(`${httpBase}/v1/host`, { method: "POST" })).status, 405);
      assert.equal((await fetch(`${httpBase}/v1/host`)).status, 426);
    });

    await t.test("routing both ways, RS256 & ES256, host list updates, ping/pong, 128 KiB frame, close", async () => {
      const hostTok = trackToken(issuer.signJwt({ sub: "acct-main" }, { alg: "RS256" }));
      const guestTok = trackToken(issuer.signJwt({ sub: "acct-main" }, { alg: "ES256" }));
      const host2Tok = trackToken(
        issuer.signJwt({ sub: "acct-main", aud: [CLIENT_ID, "project-99"], azp: CLIENT_ID }, { alg: "ES256" }),
      );

      const host1Id = makeHostId();
      const host2Id = makeHostId();

      const host1 = await connectWs(hostEndpoint, {
        protocols: ["nb-link.1", `token.${hostTok}`],
      }).waitOpen();
      assert.equal(host1.ws.protocol, "nb-link.1");
      host1.sendJson({ t: "hello", host: host1Id, name: "SECRET_HOST_NAME_7731" });

      const guest = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${guestTok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      assert.equal(guest.ws.protocol, "nb-link.1");

      // Immediate host list on connect
      assert.deepEqual(await guest.nextJson(), {
        t: "hosts",
        hosts: [{ id: host1Id, name: "SECRET_HOST_NAME_7731" }],
      });

      // Second host joins -> broadcast update
      const host2 = await connectWs(hostEndpoint, {
        protocols: ["nb-link.1", `token.${host2Tok}`],
      }).waitOpen();
      host2.sendJson({ t: "hello", host: host2Id, name: "Second Mac" });

      const updated = await guest.nextJson();
      assert.equal(updated.t, "hosts");
      assert.equal(updated.hosts.length, 2);
      assert.deepEqual(
        updated.hosts.map((h) => h.id).sort(),
        [host1Id, host2Id].sort(),
      );

      // Ping/pong auto-response on both host and guest
      host1.send("ping");
      assert.deepEqual(await host1.nextRaw(), { kind: "text", data: "pong" });
      guest.send("ping");
      assert.deepEqual(await guest.nextRaw(), { kind: "text", data: "pong" });

      // Open unknown host -> error no_host, guest stays connected
      guest.sendJson({ t: "open", host: makeHostId() });
      assert.deepEqual(await guest.nextJson(), { t: "error", code: "no_host" });

      // Open real session -> both sides notified with same 32-hex session id
      guest.sendJson({ t: "open", host: host1Id });
      const hostOpen = await host1.nextJson();
      const guestOpened = await guest.nextJson();
      assert.equal(hostOpen.t, "open");
      assert.match(hostOpen.session, /^[0-9a-f]{32}$/);
      assert.deepEqual(guestOpened, { t: "opened", session: hostOpen.session, host: host1Id });
      sensitiveSessions.push(hostOpen.session);

      const sidBuf = Buffer.from(hostOpen.session, "hex");

      // Binary routing guest -> host
      const g2h = Buffer.concat([sidBuf, Buffer.from("SECRET_G2H_PAYLOAD_8842")]);
      guest.send(g2h);
      assert.deepEqual(await host1.nextBinary(), g2h);

      // Binary routing host -> guest including exact 128 KiB limit
      const maxPayload = Buffer.alloc(128 * 1024);
      sidBuf.copy(maxPayload, 0);
      Buffer.from("SECRET_H2G_PAYLOAD_9953").copy(maxPayload, 16);
      maxPayload[maxPayload.length - 1] = 0xab;
      host1.send(maxPayload);
      assert.deepEqual(await guest.nextBinary(), maxPayload);

      // Close session from guest -> host receives close
      guest.sendJson({ t: "close", session: hostOpen.session });
      assert.deepEqual(await host1.nextJson(), { t: "close", session: hostOpen.session });

      // Open second session and close from host -> guest receives close
      guest.sendJson({ t: "open", host: host1Id });
      const hostOpen2 = await host1.nextJson();
      const guestOpened2 = await guest.nextJson();
      assert.equal(hostOpen2.session, guestOpened2.session);
      host1.sendJson({ t: "close", session: hostOpen2.session });
      assert.deepEqual(await guest.nextJson(), { t: "close", session: hostOpen2.session });

      // Host 2 disconnects -> guest sees updated host list
      await host2.close();
      assert.deepEqual(await guest.nextJson(), {
        t: "hosts",
        hosts: [{ id: host1Id, name: "SECRET_HOST_NAME_7731" }],
      });

      await guest.close();
      await host1.close();
    });

    await t.test("invalid tokens rejected with 4401 (expired, aud, azp, iss, iat, signature, alg:none, HS256-with-pubkey)", async () => {
      const nowSec = Math.floor(Date.now() / 1000);
      const validRs = issuer.signJwt({ sub: "acct-tok" }, { alg: "RS256" });
      const validEs = issuer.signJwt({ sub: "acct-tok" }, { alg: "ES256" });

      const tamperPayload = (tok) => {
        const [h, , s] = tok.split(".");
        const badBody = Buffer.from(
          JSON.stringify({ iss: issuer.issuerUrl, sub: "evil-sub", aud: CLIENT_ID, iat: nowSec, exp: nowSec + 300 }),
        ).toString("base64url");
        return `${h}.${badBody}.${s}`;
      };
      const tamperSig = (tok) => {
        const [h, b, s] = tok.split(".");
        const flipped = (s[0] === "A" ? "B" : "A") + s.slice(1);
        return `${h}.${b}.${flipped}`;
      };

      const badTokens = [
        ["expired", issuer.signJwt({ iat: nowSec - 120, exp: nowSec - 5 })],
        ["wrong audience string", issuer.signJwt({ aud: "other-client" })],
        ["wrong audience array", issuer.signJwt({ aud: ["other-a", "other-b"], azp: CLIENT_ID })],
        ["multi audience without azp", issuer.signJwt({ aud: [CLIENT_ID, "project-1"] })],
        ["wrong azp", issuer.signJwt({ aud: CLIENT_ID, azp: "other-client" })],
        ["wrong issuer", issuer.signJwt({ iss: "https://evil.example" })],
        ["future iat", issuer.signJwt({ iat: nowSec + 600, exp: nowSec + 900 })],
        ["empty sub", issuer.signJwt({ sub: "" })],
        ["tampered RS256 payload", tamperPayload(validRs)],
        ["tampered RS256 sig", tamperSig(validRs)],
        ["tampered ES256 payload", tamperPayload(validEs)],
        ["tampered ES256 sig", tamperSig(validEs)],
        ["stranger RSA key", issuer.signJwt({}, { alg: "RS256", key: "stranger-rsa" })],
        ["stranger EC key", issuer.signJwt({}, { alg: "ES256", key: "stranger-ec" })],
        ["alg none empty sig", issuer.signJwt({}, { alg: "none", sig: "" })],
        ["alg none non-empty sig", issuer.signJwt({}, { alg: "none", sig: "AAAA" })],
        ["HS256 with RSA public key PEM", issuer.signJwt({}, { alg: "HS256", hmacSecret: issuer.rsaPubPem })],
        ["HS256 with EC public key PEM", issuer.signJwt({}, { alg: "HS256", hmacSecret: issuer.ecPubPem })],
        ["HS256 with JWK JSON", issuer.signJwt({}, { alg: "HS256", hmacSecret: JSON.stringify(issuer.rsaPubJwk) })],
      ];

      for (const [label, tok] of badTokens) {
        trackToken(tok);
        const ws = connectWs(guestEndpoint, {
          protocols: ["nb-link.1", `token.${tok}`],
          origin: ALLOWED_ORIGIN,
        });
        await ws.expectClose(4401);
        assert.ok(label);
      }

      // Missing token subprotocol -> 4401
      const noTok = connectWs(guestEndpoint, {
        protocols: ["nb-link.1"],
        origin: ALLOWED_ORIGIN,
      });
      await noTok.expectClose(4401);

      // Duplicate token subprotocol -> 4401
      const dupTok = connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${validRs}`, `token.${validEs}`],
        origin: ALLOWED_ORIGIN,
      });
      await dupTok.expectClose(4401);
    });

    await t.test("origin checks: wrong origin on guest and any Origin header on host -> 4403", async () => {
      const tok = trackToken(issuer.signJwt({ sub: "acct-origin" }));

      for (const badOrigin of [
        "https://evil.example",
        "null",
        `${ALLOWED_ORIGIN}.evil.example`,
        "https://code.norfbay.ai:444",
      ]) {
        const ws = connectWs(guestEndpoint, {
          protocols: ["nb-link.1", `token.${tok}`],
          origin: badOrigin,
        });
        await ws.expectClose(4403);
      }

      // Second configured allowed origin works
      const goodGuest = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: SECOND_ALLOWED_ORIGIN,
      }).waitOpen();
      assert.deepEqual(await goodGuest.nextJson(), { t: "hosts", hosts: [] });
      await goodGuest.close();

      // Host with ANY Origin header (even an allowed guest origin) -> 4403
      for (const hostOrigin of [ALLOWED_ORIGIN, SECOND_ALLOWED_ORIGIN, "https://evil.example"]) {
        const ws = connectWs(hostEndpoint, {
          protocols: ["nb-link.1", `token.${tok}`],
          origin: hostOrigin,
        });
        await ws.expectClose(4403);
      }
    });

    await t.test("cross-account isolation: guest from account B cannot see, open, close, or inject into account A", async () => {
      const tokA = trackToken(issuer.signJwt({ sub: "acct-alice" }));
      const tokB = trackToken(issuer.signJwt({ sub: "acct-bob" }));
      const hostAId = makeHostId();

      const hostA = await connectWs(hostEndpoint, {
        protocols: ["nb-link.1", `token.${tokA}`],
      }).waitOpen();
      hostA.sendJson({ t: "hello", host: hostAId, name: "Alice Mac" });

      const guestA = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tokA}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      assert.deepEqual(await guestA.nextJson(), { t: "hosts", hosts: [{ id: hostAId, name: "Alice Mac" }] });

      guestA.sendJson({ t: "open", host: hostAId });
      const { session: sidA } = await hostA.nextJson();
      await guestA.nextJson();

      // Guest B connects under different sub
      const guestB = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tokB}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      assert.deepEqual(await guestB.nextJson(), { t: "hosts", hosts: [] });

      // Guest B tries to open Alice's host -> no_host
      guestB.sendJson({ t: "open", host: hostAId });
      assert.deepEqual(await guestB.nextJson(), { t: "error", code: "no_host" });

      // Guest B tries to close Alice's session -> ignored, session still works
      guestB.sendJson({ t: "close", session: sidA });

      // Guest B tries to inject binary frame into Alice's session -> goes nowhere
      const injectFrame = Buffer.concat([Buffer.from(sidA, "hex"), Buffer.from("injected")]);
      guestB.send(injectFrame);

      // Verify neither hostA nor guestA received anything from Bob, and session still routes
      await hostA.expectNoMessage(120);
      await guestA.expectNoMessage(120);

      const legit = Buffer.concat([Buffer.from(sidA, "hex"), Buffer.from("still-alive")]);
      guestA.send(legit);
      assert.deepEqual(await hostA.nextBinary(), legit);

      await guestA.close();
      await hostA.close();
    });

    await t.test("messages for a session the sender is not part of go nowhere, also after it closed", async () => {
      const tok = trackToken(issuer.signJwt({ sub: "acct-forged" }));
      const hostId = makeHostId();

      const host = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      host.sendJson({ t: "hello", host: hostId, name: "Shared Mac" });

      const guest1 = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await guest1.nextJson();

      const guest2 = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await guest2.nextJson();

      guest1.sendJson({ t: "open", host: hostId });
      const { session: sid1 } = await host.nextJson();
      await guest1.nextJson();

      // guest2 cannot close guest1's session
      guest2.sendJson({ t: "close", session: sid1 });

      // guest2 cannot send binary data into guest1's session
      guest2.send(Buffer.concat([Buffer.from(sid1, "hex"), Buffer.from("spoofed")]));
      await host.expectNoMessage(120);
      await guest1.expectNoMessage(120);
      guest1.send(Buffer.concat([randomBytes(16), Buffer.from("unknown-sid")]));
      await host.expectNoMessage(120);

      // A device leaves while the computer is still sending: the computer's socket and the others stay.
      guest2.sendJson({ t: "open", host: hostId });
      const { session: sid2 } = await host.nextJson();
      await guest2.nextJson();
      await guest1.close();
      assert.deepEqual(await host.nextJson(), { t: "close", session: sid1 });
      host.send(Buffer.concat([Buffer.from(sid1, "hex"), Buffer.from("late")]));
      host.send(Buffer.concat([Buffer.from(sid2, "hex"), Buffer.from("next")]));
      assert.deepEqual(await guest2.nextBinary(), Buffer.concat([Buffer.from(sid2, "hex"), Buffer.from("next")]));
      await guest2.close();

      await host.close();
    });

    await t.test("over-size and bad messages close with 4400", async () => {
      const tok = trackToken(issuer.signJwt({ sub: "acct-badmsg" }));
      const hostId = makeHostId();

      const host = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      host.sendJson({ t: "hello", host: hostId, name: "Box" });

      // Over-size binary (128 KiB + 1 byte) -> 4400 and NOT forwarded
      const gOverBin = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await gOverBin.nextJson();
      gOverBin.sendJson({ t: "open", host: hostId });
      const { session: sid } = await host.nextJson();
      await gOverBin.nextJson();

      const tooBig = Buffer.alloc(128 * 1024 + 1);
      Buffer.from(sid, "hex").copy(tooBig, 0);
      gOverBin.send(tooBig);
      await gOverBin.expectClose(4400);
      assert.deepEqual(await host.nextJson(), { t: "close", session: sid });

      // Short binary (< 16 bytes) -> 4400
      const gShortBin = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await gShortBin.nextJson();
      gShortBin.send(Buffer.alloc(15));
      await gShortBin.expectClose(4400);

      // Over-size text (> 128 KiB) -> bad_message + 4400
      const gOverText = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await gOverText.nextJson();
      gOverText.send("x".repeat(128 * 1024 + 1));
      assert.deepEqual(await gOverText.nextJson(), { t: "error", code: "bad_message" });
      await gOverText.expectClose(4400);

      // Invalid JSON -> bad_message + 4400
      const gBadJson = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      await gBadJson.nextJson();
      gBadJson.send("{not json");
      assert.deepEqual(await gBadJson.nextJson(), { t: "error", code: "bad_message" });
      await gBadJson.expectClose(4400);

      // Host hello with name > 60 characters -> bad_message + 4400
      const badNameHost = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      badNameHost.sendJson({ t: "hello", host: makeHostId(), name: "a".repeat(61) });
      assert.deepEqual(await badNameHost.nextJson(), { t: "error", code: "bad_message" });
      await badNameHost.expectClose(4400);

      // Host sending open instead of hello -> bad_message + 4400
      const wrongFirstHost = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      wrongFirstHost.sendJson({ t: "open", host: hostId });
      assert.deepEqual(await wrongFirstHost.nextJson(), { t: "error", code: "bad_message" });
      await wrongFirstHost.expectClose(4400);

      // Greeted host sending open -> bad_message + 4400
      host.sendJson({ t: "open", host: hostId });
      assert.deepEqual(await host.nextJson(), { t: "error", code: "bad_message" });
      await host.expectClose(4400);
    });

    await t.test("replacement of a host closes first with 4409, ends its sessions, and updates guest list", async () => {
      const tok = trackToken(issuer.signJwt({ sub: "acct-replace" }));
      const hostId = makeHostId();

      const host1 = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      host1.sendJson({ t: "hello", host: hostId, name: "Old Name" });

      const guest = await connectWs(guestEndpoint, {
        protocols: ["nb-link.1", `token.${tok}`],
        origin: ALLOWED_ORIGIN,
      }).waitOpen();
      assert.deepEqual(await guest.nextJson(), { t: "hosts", hosts: [{ id: hostId, name: "Old Name" }] });

      guest.sendJson({ t: "open", host: hostId });
      const { session: oldSid } = await host1.nextJson();
      await guest.nextJson();

      // Second host claims the same id
      const host2 = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
      host2.sendJson({ t: "hello", host: hostId, name: "New Name" });

      await host1.expectClose(4409);

      // Guest gets close for old session AND updated host list
      const msg1 = await guest.nextJson();
      const msg2 = await guest.nextJson();
      const byType = Object.fromEntries([msg1, msg2].map((m) => [m.t, m]));
      assert.deepEqual(byType.close, { t: "close", session: oldSid });
      assert.deepEqual(byType.hosts, { t: "hosts", hosts: [{ id: hostId, name: "New Name" }] });

      // New session routes to host2
      guest.sendJson({ t: "open", host: hostId });
      const { session: newSid } = await host2.nextJson();
      assert.deepEqual(await guest.nextJson(), { t: "opened", session: newSid, host: hostId });
      const frame = Buffer.concat([Buffer.from(newSid, "hex"), Buffer.from("to-host2")]);
      guest.send(frame);
      assert.deepEqual(await host2.nextBinary(), frame);

      await guest.close();
      await host2.close();
    });

    await t.test("limits: 10 hosts (4429), 20 guests (4429), 40 sessions (too_many)", async () => {
      const tok = trackToken(issuer.signJwt({ sub: "acct-limits" }));
      const hosts = [];
      const guests = [];

      try {
        const hostIds = [];
        for (let i = 0; i < 10; i++) {
          const id = makeHostId();
          hostIds.push(id);
          const h = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] }).waitOpen();
          h.sendJson({ t: "hello", host: id, name: `Host ${i}` });
          hosts.push(h);
        }

        // 11th host rejected with 4429
        const host11 = connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${tok}`] });
        await host11.expectClose(4429);

        for (let i = 0; i < 20; i++) {
          const g = await connectWs(guestEndpoint, {
            protocols: ["nb-link.1", `token.${tok}`],
            origin: ALLOWED_ORIGIN,
          }).waitOpen();
          const list = await g.nextJson();
          assert.equal(list.t, "hosts");
          assert.equal(list.hosts.length, 10);
          guests.push(g);
        }

        // 21st guest rejected with 4429
        const guest21 = connectWs(guestEndpoint, {
          protocols: ["nb-link.1", `token.${tok}`],
          origin: ALLOWED_ORIGIN,
        });
        await guest21.expectClose(4429);

        // Open 40 sessions across guests/hosts
        const openedSessions = [];
        for (let i = 0; i < 40; i++) {
          const g = guests[i % guests.length];
          const hIdx = i % hosts.length;
          g.sendJson({ t: "open", host: hostIds[hIdx] });
          const hostMsg = await hosts[hIdx].nextJson();
          const guestMsg = await g.nextJson();
          assert.equal(hostMsg.t, "open");
          assert.equal(guestMsg.t, "opened");
          assert.equal(hostMsg.session, guestMsg.session);
          openedSessions.push({ g, h: hosts[hIdx], sid: guestMsg.session });
        }

        // 41st session gets {"t":"error","code":"too_many"} without closing socket
        guests[0].sendJson({ t: "open", host: hostIds[0] });
        assert.deepEqual(await guests[0].nextJson(), { t: "error", code: "too_many" });

        // Closing one session frees a slot so a new open succeeds
        const freed = openedSessions.pop();
        freed.g.sendJson({ t: "close", session: freed.sid });
        assert.deepEqual(await freed.h.nextJson(), { t: "close", session: freed.sid });

        guests[0].sendJson({ t: "open", host: hostIds[0] });
        const reopenHost = await hosts[0].nextJson();
        const reopenGuest = await guests[0].nextJson();
        assert.equal(reopenHost.t, "open");
        assert.equal(reopenGuest.t, "opened");
      } finally {
        await Promise.all([...guests.map((g) => g.close()), ...hosts.map((h) => h.close())]);
      }
    });

    await t.test("alarms: token expiry closes with 4401 and missing hello closes with 4408", async () => {
      const nowSec = Math.floor(Date.now() / 1000);
      const shortTok = trackToken(issuer.signJwt({ sub: "acct-alarm-exp", iat: nowSec, exp: nowSec + 2 }));
      const longTok = trackToken(issuer.signJwt({ sub: "acct-alarm-exp", iat: nowSec, exp: nowSec + 300 }));
      const helloTok = trackToken(issuer.signJwt({ sub: "acct-alarm-hello", iat: nowSec, exp: nowSec + 300 }));

      // Start both deadline tests concurrently so total time is ~10.5s instead of 12.5s.
      const expCheck = (async () => {
        const hostId = makeHostId();
        const host = await connectWs(hostEndpoint, { protocols: ["nb-link.1", `token.${shortTok}`] }).waitOpen();
        host.sendJson({ t: "hello", host: hostId, name: "Ephemeral Host" });

        const guest = await connectWs(guestEndpoint, {
          protocols: ["nb-link.1", `token.${longTok}`],
          origin: ALLOWED_ORIGIN,
        }).waitOpen();
        assert.deepEqual(await guest.nextJson(), { t: "hosts", hosts: [{ id: hostId, name: "Ephemeral Host" }] });

        guest.sendJson({ t: "open", host: hostId });
        const { session: sid } = await host.nextJson();
        await guest.nextJson();

        await host.expectClose(4401, 6000);
        const m1 = await guest.nextJson();
        const m2 = await guest.nextJson();
        const byType = Object.fromEntries([m1, m2].map((m) => [m.t, m]));
        assert.deepEqual(byType.close, { t: "close", session: sid });
        assert.deepEqual(byType.hosts, { t: "hosts", hosts: [] });
        await guest.close();
      })();

      const noHelloCheck = (async () => {
        const silentHost = await connectWs(hostEndpoint, {
          protocols: ["nb-link.1", `token.${helloTok}`],
        }).waitOpen();
        // Ping auto-response does not satisfy hello.
        silentHost.send("ping");
        assert.deepEqual(await silentHost.nextRaw(), { kind: "text", data: "pong" });
        await silentHost.expectClose(4408, 14_000);
      })();

      await Promise.all([expCheck, noHelloCheck]);
    });

    await t.test("OIDC discovery fallback when OIDC_JWKS_URI is omitted", async () => {
      const relay = await startLocalRelay({
        port: 0,
        issuer: issuer.issuerUrl,
        jwksUri: "",
        clientId: CLIENT_ID,
        allowedOrigins: ALLOWED_ORIGIN,
      });
      try {
        const before = issuer.discoveryRequests;
        const tok = issuer.signJwt({ sub: "acct-discovery" }, { alg: "ES256" });
        const guest = await connectWs(`${relay.wsUrl}/v1/guest`, {
          protocols: ["nb-link.1", `token.${tok}`],
          origin: ALLOWED_ORIGIN,
        }).waitOpen();
        assert.deepEqual(await guest.nextJson(), { t: "hosts", hosts: [] });
        assert.ok(issuer.discoveryRequests > before, "expected discovery endpoint to be queried");
        await guest.close();
      } finally {
        await relay.close();
      }
    });

    await t.test("nothing about tokens, sessions, host names, or messages is logged", async () => {
      // Shut down gently after all traffic, then inspect every byte written to stdout and stderr.
      assert.equal(proc.stdout, `${proc.wsUrl}\n`, `stdout had unexpected output: ${JSON.stringify(proc.stdout)}`);
      const combined = `${proc.stdout}\n${proc.stderr}`;
      for (const tok of sensitiveTokens) {
        assert.ok(!combined.includes(tok), "raw token appeared in logs");
        for (const seg of tok.split(".")) {
          if (seg.length >= 16) {
            assert.ok(!combined.includes(seg), "token segment appeared in logs");
          }
        }
      }
      for (const marker of sensitiveMarkers) {
        assert.ok(!combined.includes(marker), `sensitive marker ${marker} appeared in logs`);
      }
      for (const sid of sensitiveSessions) {
        assert.ok(!combined.includes(sid), `session id ${sid} appeared in logs`);
      }
    });
  } finally {
    await proc.stop();
    await issuer.close();
  }
});
