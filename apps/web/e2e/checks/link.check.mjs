// End-to-end NorfBay link check: real daemon (`nbd`), real Cloudflare Worker relay (`apps/relay/local.mjs`),
// real stand-in OIDC issuer (`stand-in-identity.mjs`), and real hosted website (`code.norfbay.ai`) in Chrome.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { extname, join } from "node:path";
import worker from "../../cloudflare/worker.ts";
import { startLocalRelay } from "../../../relay/local.mjs";
import { sleep } from "../browser.mjs";
import { WATCH } from "../far.mjs";
import { poll } from "../helpers.mjs";
import { startIdentity } from "../stand-in-identity.mjs";
import { SITE, openSite } from "../website.mjs";

const CLIENT_ID = "405438044854812684";
const DIST = new URL("../../dist/", import.meta.url);
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".json": "application/json",
  ".woff2": "font/woff2",
  ".jpg": "image/jpeg",
};

export const options = {
  projects: 1,
  threads: 2,
  messages: 0,
  env: (port) => ({
    NB_LINK_ISSUER: `http://localhost:${port + 10}`,
    NB_LINK_URL: `ws://127.0.0.1:${port + 11}`,
  }),
};

/** Counts the pieces that the page unpacks. After `localStorage.broken` its browser gives nothing back. */
const UNPACKED = `(() => {
  const Real = window.DecompressionStream;
  window.__pieces = 0;
  window.__unpackers = 0;
  window.DecompressionStream = class {
    constructor(format) {
      window.__unpackers++;
      const count = new TransformStream({ transform(piece, out) { window.__pieces++; if (!localStorage.broken) out.enqueue(piece); } });
      return { writable: count.writable, readable: count.readable.pipeThrough(new Real(format)) };
    }
  };
})()`;

/** Serves the real built website with loopback-only test meta tags pointing at the local issuer and relay. */
function testSite(issuerUrl, relayUrl) {
  const metas = `<meta name="nb-link-issuer" content="${issuerUrl}"><meta name="nb-link-relay" content="${relayUrl}">`;
  const ASSETS = {
    async fetch(request) {
      const file = new URL(`.${new URL(request.url).pathname}`, DIST);
      const found = !file.pathname.endsWith("/") && existsSync(file) ? file : new URL("index.html", DIST);
      const type = TYPES[extname(found.pathname)] ?? "application/octet-stream";
      if (found.pathname.endsWith("index.html")) {
        const html = readFileSync(found, "utf8").replace("</head>", `${metas}</head>`);
        return new Response(html, { headers: { "Content-Type": type } });
      }
      return new Response(readFileSync(found), { headers: { "Content-Type": type } });
    },
  };
  return (request) => worker.fetch(request, { ASSETS });
}

export default async function ({ sandbox, chrome, check }) {
  const identity = await startIdentity(sandbox.port + 10, { client: CLIENT_ID, website: SITE });
  const startRelay = () => startLocalRelay({
    port: sandbox.port + 11,
    issuer: identity.url,
    jwksUri: `${identity.url}/keys`,
    clientId: CLIENT_ID,
    allowedOrigins: SITE,
  });
  let relay = await startRelay();

  try {
    await body();
  } finally {
    await relay.close();
    await identity.close();
  }

  async function body() {
    const { api, base, home } = sandbox;
    const { project, threads } = sandbox.projects[0];
    const shot = (it, name) => process.env.E2E_SHOTS && it.shot(join(process.env.E2E_SHOTS, `${name}.jpg`));
    const front = (it) => it.send("Page.bringToFront");
    const account = () => api("GET", "/api/account");
    const status = async (method, path, payload, headers = {}) =>
      (await fetch(base + path, {
        method,
        headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers },
        body: payload === undefined ? undefined : JSON.stringify(payload),
      })).status;

    const at = `/?project=${project.id}&thread=${threads[0].id}`;
    const openPhoneSettings = async (it) => {
      await front(it);
      await it.goto(at);
      await it.key(",", process.platform === "darwin" ? "m" : "c");
      await it.until("document.querySelector('[data-settings-tab=phone]')", 10_000);
      await it.ev("document.querySelector('[data-settings-tab=phone]').click()");
      return it.until("document.querySelector('[data-norfbay-account]')", 10_000);
    };

    // 1. Without signing in, NB Code works locally and does not connect to the relay.
    const initial = await account();
    check("without an account NB Code is signed out and link is off", initial.signed_in === false && initial.link.on === false && initial.link.state === "off", initial);

    const computer = await chrome.page(base, "desktop");
    await computer.send("Page.addScriptToEvaluateOnNewDocument", { source: WATCH });
    check("Phone and tablet settings show optional NorfBay sign-in", await openPhoneSettings(computer));
    const signedOutText = await computer.ev("document.querySelector('[data-norfbay-account]').innerText");
    check(
      "copy explains it is optional and encrypted between devices",
      /Optional/i.test(signedOutText) && /Encrypted between your devices\. The relay can't read it\./.test(signedOutText),
      signedOutText,
    );
    await shot(computer, "link-settings-signed-out");

    // 2. An agent cannot sign in, toggle link, allow/remove devices, or sign out.
    const agent = { "x-nb-asker": threads[0].id };
    check(
      "an agent cannot change /api/account",
      (await status("POST", "/api/account/sign-in", undefined, agent)) === 403 &&
        (await status("PUT", "/api/account/link", { on: true }, agent)) === 403 &&
        (await status("DELETE", "/api/account/sign-in", undefined, agent)) === 403,
    );
    check("an unknown callback state is refused", (await status("GET", "/api/account/callback?code=x&state=made-up")) === 400);

    // 3. Sign in on the computer through the real OIDC PKCE flow against stand-in-identity.
    await computer.click("[data-account-sign-in]");
    await front(computer);
    check(
      "signing in on the computer turns NorfBay link on and connects to the real relay",
      await poll(async () => {
        const now = await account();
        return now.signed_in && now.email === "sam@acme.internal" && now.link.on && now.link.state === "online";
      }, 20_000),
      await account(),
    );
    check(
      "refresh token is not stored in plaintext account.json",
      !existsSync(join(home, "account.json")) || !readFileSync(join(home, "account.json"), "utf8").includes("again"),
    );
    await computer.until("document.querySelector('[data-account-link-state=online]')", 10_000);
    await shot(computer, "link-settings-online");

    // Close Settings on the computer so the global waiting-device dialog can surface over the main workspace.
    await computer.key("Escape");
    await computer.until("!document.querySelector('[data-norfbay-account]')", 10_000);

    // 4. Open code.norfbay.ai at phone width (390 px), sign in with NorfBay, and verify the 6-digit handshake.
    const siteHandler = testSite(identity.url, relay.wsUrl);
    const phone = await openSite(chrome, SITE, siteHandler, "phone");
    await phone.send("Page.addScriptToEvaluateOnNewDocument", { source: `${WATCH};${UNPACKED}` });
    await phone.visit("/");
    check(
      "website start page offers Sign in with NorfBay first and keeps Connect another way",
      await phone.until("document.querySelector('[data-hosted-start] [data-norfbay-sign-in]') && document.querySelector('[data-hosted-start] [data-connect-computer]')", 15_000),
    );
    check("start page fits phone width", await phone.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot(phone, "link-start-phone");

    await phone.click("[data-norfbay-sign-in]");
    check(
      "website completes OIDC PKCE sign-in, removes code from URL, and reaches 6-digit verification",
      await phone.until("document.querySelector('[data-link-verify]') && document.querySelector('[data-link-code]')", 25_000),
      await phone.ev("document.body.innerText.slice(0, 400)"),
    );
    check("authorization code was removed from the address bar", !(await phone.ev("location.href")).includes("code="));
    check("ID token is in sessionStorage only, never localStorage", await phone.ev("(() => { const { idToken } = JSON.parse(sessionStorage.getItem('nb-link:session')); return idToken.length > 100 && !JSON.stringify({ ...localStorage }).includes(idToken); })()"));
    check("verify screen fits phone width", await phone.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot(phone, "link-verify-phone");

    // 5. Computer surfaces the global waiting-device dialog with the exact same 6 digits.
    await front(computer);
    check(
      "computer shows the waiting-device dialog with matching six digits",
      await computer.until("document.querySelector('[data-link-device-request]') && document.querySelector('[data-link-device-code]')", 15_000),
    );
    const phoneCode = (await phone.ev("document.querySelector('[data-link-code]').innerText")).replace(/\s+/g, "");
    const computerCode = (await computer.ev("document.querySelector('[data-link-device-code]').innerText")).replace(/\s+/g, "");
    check("both devices computed the exact same 6-digit code", /^\d{6}$/.test(phoneCode) && phoneCode === computerCode, { phoneCode, computerCode });
    await shot(computer, "link-approve-desktop");

    // Wrong code and agent approval must fail.
    const waitingId = (await account()).waiting[0]?.id;
    const wrongCode = phoneCode === "000000" ? "000001" : "000000";
    check(
      "allowing with a wrong code or from an agent is refused",
      !!waitingId &&
        (await status("POST", `/api/account/devices/${encodeURIComponent(waitingId)}/allow`, { code: wrongCode })) === 403 &&
        (await status("POST", `/api/account/devices/${encodeURIComponent(waitingId)}/allow`, { code: phoneCode }, agent)) === 403,
    );

    // Clicking only one side is not enough: host clicks Allow first; phone must still wait for "The numbers match".
    await computer.click("[data-allow-link-device]");
    check("computer closes dialog and lists device as allowed", await computer.until("!document.querySelector('[data-link-device-request]')", 10_000));
    await front(phone);
    check(
      "phone still waits for the user to confirm the numbers match",
      await phone.until("document.querySelector('[data-numbers-match]') && document.body.innerText.includes('allowed this browser')", 10_000),
    );

    // Phone confirms "The numbers match" -> encrypted app mounts and loads the computer's projects.
    await phone.click("[data-numbers-match]");
    check(
      "after both confirm, code.norfbay.ai opens the computer over the encrypted link",
      await phone.until("document.querySelector('[data-link-bar]') && document.querySelector('.nb-composer-input')", 25_000),
      await phone.ev("document.body.innerText.slice(0, 400)"),
    );
    check(
      "projects load through encrypted HTTP",
      await poll(() => phone.ev("fetch('/api/workspace/tree').then((r) => r.text()).then((t) => t.includes('Project 1'))"), 15_000),
    );
    check("connected phone view fits phone width", await phone.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot(phone, "link-connected-phone");

    // 6. Send a real chat message from the phone and receive the streamed reply over the encrypted link.
    // Both show this thread, as a window hears only a few words about the others.
    await front(computer);
    await computer.goto(`/?project=${project.id}&thread=${threads[1].id}`);
    await computer.until("__lines.some((line) => line.at) && document.querySelector('.nb-composer-input')", 15_000);
    await front(phone);
    await phone.ev(`(async () => {
      const res = await fetch(${JSON.stringify(`/api/threads/${threads[1].id}/send`)}, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ content: "Hello over encrypted NorfBay link" }),
      });
      return res.status;
    })()`);
    check(
      "a message sent from the phone runs an agent turn on the computer",
      await poll(async () => {
        const { timeline } = await api("GET", `/api/threads/${threads[1].id}/state`);
        return timeline.some((item) => item.role === "assistant" && item.content);
      }, 20_000),
    );

    // All but the word that a window has just begun to show the thread, which only that one hears.
    const events = async (it) => (await it.ev("__read")).filter((event) => event.includes(threads[1].id) && !event.includes('"thread_shown"'));
    const there = await events(phone);
    let sent;
    await poll(async () => (sent = await events(computer)).length >= sent.indexOf(there[0]) + there.length); // its window is behind the other one, and slower
    check("its events come packed through the relay", there.length > 0 && (await phone.ev("__pieces")) >= there.length, { events: there.length, pieces: await phone.ev("__pieces") });
    check("and each is the same as on the computer", there.join("\n") === sent.slice(sent.indexOf(there[0]), sent.indexOf(there[0]) + there.length).join("\n"), [there, sent].map((events) => events.map((event) => JSON.parse(event).event.type)));

    const connected = "document.querySelector('[data-link-bar][data-machine-bar=online]') && document.querySelector('.nb-composer-input')";
    const reply = (await api("GET", `/api/threads/${threads[1].id}/state`)).timeline.find((item) => item.role === "assistant" && item.content).content;
    await phone.visit(`/?project=${project.id}&thread=${threads[1].id}`);
    check("after loading again the phone opens the computer by itself, without a new code", await phone.until(connected, 20_000), await phone.ev("document.body.innerText.slice(0, 400)"));
    check(
      "the reply is on the phone's screen",
      await phone.until(`document.body.innerText.includes(${JSON.stringify(reply.split("\n")[0].slice(0, 30))})`, 10_000),
      { reply: reply.slice(0, 80), shown: await phone.ev("document.body.innerText.slice(0, 400)") },
    );
    await shot(phone, "link-reply-phone");

    // Unpacking breaks in this browser.
    await phone.ev("localStorage.setItem('broken', 'yes')");
    await phone.visit(`/?project=${project.id}&thread=${threads[1].id}`);
    await phone.until(connected, 20_000);
    await phone.until("__pieces > 0 && __unpackers === 1", 5_000);
    await sleep(11_000);
    await api("POST", `/api/threads/${threads[1].id}/send`, { content: "Written without packed events" });
    check(
      "a browser that can't unpack gets text through the relay too",
      (await phone.until("__read.length > 5 && document.body.innerText.includes('Written without packed events')", 15_000)) && (await phone.ev("__unpackers")) === 1,
      await phone.ev("({ read: __read.length, pieces: __pieces, unpackers: __unpackers })"),
    );
    await phone.ev("localStorage.removeItem('broken')");
    await phone.visit(`/?project=${project.id}&thread=${threads[1].id}`);
    await phone.until(connected, 20_000);

    // Pictures, frames and documents: what a browser loads by itself, at an address where the computer isn't.
    const upload = await phone.ev(`(async () => {
      const canvas = Object.assign(document.createElement("canvas"), { width: 1100, height: 900 });
      const brush = canvas.getContext("2d"), noise = brush.createImageData(1100, 900);
      for (let at = 0; at < noise.data.length; at += 65536) crypto.getRandomValues(noise.data.subarray(at, Math.min(at + 65536, noise.data.length)));
      brush.putImageData(noise, 0, 0);
      const data_base64 = canvas.toDataURL("image/png");
      const post = fetch("/api/fs/attachments", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ filename: "noise.png", data_base64 }) });
      const others = await Promise.all(Array.from({ length: 100 }, () => fetch("/api/workspace/tree").then(async (r) => [r.status, (await r.text()).slice(0, 200)])));
      const answer = await post;
      return { status: answer.status, sent: data_base64.length, others: others.filter(([status, text]) => status === 200 && text.includes("Project 1")).length, first: others[0], ...(await answer.json()) };
    })()`);
    check("a big upload and 100 requests at the same time all get through", upload.status === 200 && upload.sent > 2_000_000 && upload.others === 100, { ...upload, data_base64: undefined });
    const seen = await phone.ev(`new Promise((resolve) => {
      const image = new Image();
      image.onload = () => resolve([image.naturalWidth, image.naturalHeight].join());
      image.onerror = () => resolve("couldn't be loaded");
      image.src = ${JSON.stringify(upload.preview_url)};
    })`);
    check("a picture from the computer is shown", seen === "1100,900", { seen, address: upload.preview_url, worker: await phone.ev("navigator.serviceWorker.controller?.scriptURL"), bar: await phone.ev("document.querySelector('[data-machine-bar]')?.dataset.machineBar") });
    const drawn = await phone.ev(`new Promise((resolve) => {
      const frame = Object.assign(document.createElement("iframe"), { src: "/api/visual" });
      frame.setAttribute("sandbox", "allow-scripts");
      addEventListener("message", ({ data, source }) => source === frame.contentWindow && resolve(data));
      frame.onload = () => frame.contentWindow.postMessage("<script>parent.postMessage('drawn by ' + origin, '*')</" + "script>", "*");
      setTimeout(resolve, 8000, "nothing");
      document.body.append(frame);
    })`);
    check("what a model draws runs in a frame without the website's rights", drawn === "drawn by null", drawn);
    const text = "BT /F1 36 Tf 20 100 Td (Hello) Tj ET";
    writeFileSync(join(sandbox.projects[0].dir, "one.pdf"), `%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>endobj\n4 0 obj<</Length ${text.length}>>stream\n${text}\nendstream endobj\n5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\ntrailer<</Root 1 0 R>>`);
    await phone.ev(`window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: ${JSON.stringify(join(sandbox.projects[0].dir, "one.pdf"))} } }))`);
    check(
      "a PDF from the computer opens",
      await phone.until("document.querySelector('iframe[title=\"one.pdf\"]')?.src.startsWith('blob:https://code.norfbay.ai/')", 10_000),
      await phone.ev("document.body.innerText.slice(0, 300)"),
    );
    if (process.env.E2E_SHOTS) await sleep(1_500); // The browser's viewer draws after it has loaded.
    await shot(phone, "link-pdf-phone");
    await phone.visit(`/?project=${project.id}&thread=${threads[1].id}`);
    await phone.until(connected, 20_000);

    // The relay goes away for a moment, as it does when it is updated.
    await phone.ev("(window.stayed = true, document.querySelector('.nb-composer-input').focus())");
    await phone.type("half a thought");
    await relay.close();
    check("without the relay the phone says that it is reconnecting", await phone.until("document.querySelector('[data-link-bar][data-machine-bar=reconnecting]')", 15_000));
    await shot(phone, "link-reconnecting-phone");
    relay = await startRelay();
    check("it comes back by itself, with the app still open", (await phone.until(connected, 40_000)) && (await phone.ev("window.stayed === true && document.querySelector('.nb-composer-input').textContent.includes('half a thought') || document.querySelector('.nb-composer-input').value?.includes('half a thought')")));
    check("and requests work again", await poll(() => phone.ev("fetch('/api/workspace/tree').then((r) => r.ok, () => false)"), 10_000));

    // The sign-in runs out while the app is open.
    await phone.ev("(() => { const now = JSON.parse(sessionStorage.getItem('nb-link:session')); now.exp = Math.floor(Date.now() / 1000) + 21; sessionStorage.setItem('nb-link:session', JSON.stringify(now)); })()");
    await phone.visit(`/?project=${project.id}&thread=${threads[1].id}`);
    await phone.until(connected, 20_000);
    await sleep(7_000);
    await phone.ev("window.dispatchEvent(new Event('online'))");
    check(
      "when the sign-in runs out the app stays open and offers to sign in again",
      await phone.until("document.querySelector('[data-machine-bar=signed_out] [data-link-bar-button=sign-in-again]') && document.querySelector('.nb-composer-input')", 10_000),
      await phone.ev("document.body.innerText.slice(0, 300)"),
    );
    await shot(phone, "link-signed-out-phone");
    await phone.click("[data-link-bar-button=sign-in-again]");
    check(
      "signing in again leads back to the same thread without a new code",
      (await phone.until(connected, 25_000)) && (await phone.ev("location.search")).includes(threads[1].id),
      await phone.ev("location.href + document.body.innerText.slice(0, 300)"),
    );

    // 7. Caller::Linked cannot call computer-only /api/account mutation endpoints.
    const remoteMutateStatus = await phone.ev(`(async () => {
      const r1 = await fetch("/api/account/link", { method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify({ on: false }) });
      const r2 = await fetch("/api/account/sign-in", { method: "DELETE" });
      return [r1.status, r2.status];
    })()`);
    check("linked browser is refused on computer-only account routes", remoteMutateStatus[0] === 403 && remoteMutateStatus[1] === 403, remoteMutateStatus);

    // A key would go on working after the device is removed.
    const forKeys = await phone.ev(`Promise.all([["POST", "/api/key/ask"], ["POST", "/api/key/redeem"], ["POST", "/api/key/open"], ["GET", "/api/devices"], ["POST", "/api/devices/link"]].map(([method, path]) =>
      fetch(path, { method, ...(method === "POST" && { headers: { "content-type": "application/json" }, body: "{}" }) }).then((r) => r.status)))`);
    check("and can't get a key or let anyone in", forKeys.every((answer) => answer === 403), forKeys);
    check("the website has no key and puts none into an address", await phone.ev("localStorage.getItem('nb-key') === null && ![...document.querySelectorAll('[src], [href]')].some((it) => /[?&]k=/.test(it.src ?? it.href))"));

    // 8. A different NorfBay account cannot see this computer on the relay.
    const savedPerson = identity.person;
    identity.person = { sub: "u2", email: "other@acme.internal", email_verified: true, name: "Other Person", groups: [] };
    const stranger = await openSite(chrome, SITE, siteHandler, "desktop");
    await stranger.visit("/");
    await stranger.until("document.querySelector('[data-norfbay-sign-in]')", 15_000);
    await stranger.click("[data-norfbay-sign-in]");
    check(
      "another NorfBay account sees no computers online",
      await stranger.until("document.querySelector('[data-link-no-hosts]')", 20_000),
      await stranger.ev("document.body.innerText.slice(0, 300)"),
    );
    await stranger.close();
    identity.person = savedPerson;

    // 9. Removing the allowed device on the computer cuts off the phone immediately.
    check("computer settings show the allowed device as online", await openPhoneSettings(computer));
    await computer.until(`document.querySelector('[data-account-device]')`, 10_000);
    await shot(computer, "link-settings-device");
    await computer.ev("document.querySelector('[data-account-device] button').click()");
    await computer.ev("document.querySelector('[data-account-device] button').click()");
    check("device is removed from the computer", await poll(async () => (await account()).devices.length === 0, 10_000));

    await front(phone);
    check(
      "removed phone is cut off and cannot fetch from the computer",
      await phone.until("document.querySelector('[data-link-verify]') && !document.querySelector('.nb-composer-input')", 15_000),
      await phone.ev("document.body.innerText.slice(0, 300)"),
    );
    await sleep(2_000);
    check(
      "and it stays out",
      (await phone.ev("fetch('/api/workspace/tree').then((r) => r.status, () => 'refused')")) === "refused" && (await phone.ev("!!document.querySelector('[data-link-verify]')")),
    );

    // 10. Signing out on the computer ends the relay connection and turns link off.
    await front(computer);
    await computer.ev("[...document.querySelectorAll('[data-norfbay-account] button')].find((b) => b.innerText.trim() === 'Sign out').click()");
    await computer.ev("[...document.querySelectorAll('[data-norfbay-account] button')].find((b) => b.innerText.trim() === 'Sign out').click()");
    check(
      "signing out turns NorfBay link off",
      await poll(async () => {
        const now = await account();
        return !now.signed_in && !now.link.on && now.link.state === "off";
      }, 10_000),
    );

    // Light theme phone check on settings
    const light = await chrome.page(base, "phone", { theme: "light" });
    await openPhoneSettings(light);
    check("light phone settings fit width", await light.ev("document.documentElement.scrollWidth <= innerWidth"));
    await shot(light, "link-settings-phone-light");
    await light.close();

    const badErrors = [...computer.errors, ...phone.errors].filter((err) => !/Failed to load resource|Failed to fetch|WebSocket connection to/.test(String(err)));
    check("no unexpected errors in computer or phone pages", badErrors.length === 0, badErrors.slice(0, 5));

    await phone.close();
    await computer.close();
  }
}
