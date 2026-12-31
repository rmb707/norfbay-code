// Each browser and device needs a key: a container on this computer is refused, a local browser or phone gets in
// after a yes (with matching number) or a one-time `#allow=` link, programs on a device are separate, and no key
// appears in logs, history, or the diagnostics report.
import { createServer, request } from "node:http";
import { readFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_CODE_ALLOWED_LOGINS: "owner@example.com" } };

/** A local proxy that acts like `tailscale serve` for one remote device IP, prepending `/{wayIn}`. */
export async function tailscaleProxy(sandbox, address, useWayIn = true, login = "owner@example.com") {
  const prefix = useWayIn ? `/${sandbox.wayIn}` : "";
  const extra = {
    host: "laptop.tail1234.ts.net",
    "tailscale-user-login": login,
    "x-forwarded-for": address,
  };
  const pass = (req) => {
    const headers = { ...req.headers, ...extra };
    if (headers.origin) headers.origin = "https://laptop.tail1234.ts.net";
    return request({ host: "127.0.0.1", port: sandbox.port, path: prefix + req.url, method: req.method, headers });
  };
  const server = createServer((req, res) => {
    const up = pass(req);
    up.on("response", (ans) => {
      res.writeHead(ans.statusCode, ans.headers);
      ans.pipe(res);
    });
    up.on("error", () => res.destroy());
    req.pipe(up);
  });
  server.on("upgrade", (req, sock) => {
    const up = pass(req);
    up.on("upgrade", (ans, other) => {
      const lines = Object.entries(ans.headers).map(([k, v]) => `${k}: ${v}`);
      sock.write(["HTTP/1.1 101 Switching Protocols", ...lines, "", ""].join("\r\n"));
      for (const [a, b] of [[sock, other], [other, sock]]) a.on("error", () => b.destroy()).on("close", () => b.destroy()).pipe(b);
    });
    up.on("response", () => sock.destroy());
    up.on("error", () => sock.destroy());
    up.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return { base: `http://127.0.0.1:${port}`, close: () => new Promise((resolve) => server.close(resolve)) };
}

export default async function ({ sandbox, chrome, check }) {
  const raw = (path, method = "GET", headers = {}, body = null) => new Promise((resolve, reject) => {
    const req = request({ host: "127.0.0.1", port: sandbox.port, path, method, headers }, async (ans) => {
      let text = "";
      for await (const part of ans) text += part;
      resolve({ status: ans.statusCode, text });
    });
    req.on("error", reject);
    if (body) req.write(body);
    req.end();
  });
  const from = (address, path, method = "GET", { wayIn = true, key = null } = {}) => {
    const headers = {
      host: "laptop.tail1234.ts.net",
      "tailscale-user-login": "owner@example.com",
      "x-forwarded-for": address,
      accept: "application/json",
      ...(key ? { "x-nb-key": key } : {}),
    };
    return raw(`${wayIn ? `/${sandbox.wayIn}` : ""}${path}`, method, headers);
  };
  const [phone, tablet, laptop] = ["100.64.0.9", "100.64.0.10", "100.64.0.11"];

  // 1. Container on this computer without a key gets only refusals.
  const noKey = await raw("/api/projects", "GET", { host: `127.0.0.1:${sandbox.port}` });
  check("a local container without a key is refused (401)", noKey.status === 401 && noKey.text.includes("key_required"), noKey);
  const badRedeem = await raw("/api/key/redeem", "POST", { host: `127.0.0.1:${sandbox.port}`, "content-type": "application/json" }, JSON.stringify({ code: "0".repeat(32) }));
  check("a guessed code is refused", badRedeem.status === 403, badRedeem.status);
  const publicHealth = JSON.parse((await raw("/api/health", "GET", { host: `127.0.0.1:${sandbox.port}` })).text);
  check("health without a key says allowed=false and omits private state", publicHealth.ok === true && publicHealth.allowed === false && publicHealth.safe_to_swap === undefined, publicHealth);

  // Desktop window (has the computer's own key).
  const page = await chrome.page(sandbox.base);
  await page.goto("/");
  await page.settled();

  // 2. A local browser without a key sees KeyGate and gets in via one-time `#allow=` link, stripping the hash.
  const localGuest = await chrome.page(sandbox.base, "desktop", { key: null });
  await localGuest.send("Page.navigate", { url: sandbox.base + "/" });
  check("a local browser without a key sees the gate with Open NB Code", await localGuest.until("document.querySelector('[data-get-in=waiting]') && document.querySelector('[data-open-here]')", 10_000));
  const { address: oneTimeLink } = await sandbox.api("POST", "/api/devices/link");
  const codeUsed = oneTimeLink.split("#allow=")[1];
  await localGuest.send("Page.navigate", { url: oneTimeLink });
  await localGuest.ready();
  check("opening the one-time link lets the local browser in and strips #allow from history", !(await localGuest.ev("window.location.href")).includes("allow="), await localGuest.ev("window.location.href"));
  const redeemedKey = await localGuest.ev("localStorage.getItem('nb-key')");
  check("the browser keeps its own key, distinct from the computer key", !!redeemedKey && redeemedKey.length === 64 && redeemedKey !== sandbox.key);
  await localGuest.close();

  // A container asks again and again while the owner's second browser waits. It raises no question and takes nobody's place.
  const second = await chrome.page(sandbox.base, "desktop", { key: null });
  await second.send("Page.addScriptToEvaluateOnNewDocument", { source: "localStorage.removeItem(\"nb-key\")" });
  await second.send("Page.navigate", { url: sandbox.base + "/" });
  check("a second browser here says which number to allow", await second.until("/^\\d{4}$/.test(document.querySelector('[data-number-here]')?.innerText)", 10_000));
  const secondNumber = await second.ev("document.querySelector('[data-number-here]').innerText");
  for (let round = 0; round < 12; round++) {
    await raw("/api/key/ask", "POST", { host: `127.0.0.1:${sandbox.port}`, "content-type": "application/json" }, "{}");
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  check("a container that keeps asking doesn't change it", (await second.ev("document.querySelector('[data-number-here]')?.innerText")) === secondNumber);
  await new Promise((resolve) => setTimeout(resolve, 2000));
  check("and no question gets in the owner's way", !(await page.ev("document.querySelector('[data-device-request]')")));
  await page.key(",", "m");
  await page.until("document.querySelector('[data-settings-tab=phone]')");
  await page.click("[data-settings-tab=phone]");
  check("a NorfBay account is not offered before its relay runs", (await page.until("document.querySelector('[data-phone-step]')", 10_000)) && !(await page.ev("document.querySelector('[data-norfbay-account]')")) && (await sandbox.api("GET", "/api/account")).offered === false);
  const mine = `[...document.querySelectorAll('[data-waiting-device]')].find((row) => row.innerText.includes('shows ${secondNumber}'))`;
  check("Settings says who could be asking", await page.until(`${mine}?.innerText.includes('Any program or container here')`, 10_000), await page.ev("document.querySelector('[data-waiting-device]')?.innerText ?? ''"));
  if (process.env.E2E_SHOTS) {
    // The second browser opened in front of it, and a page behind another one draws nothing.
    await page.send("Page.bringToFront");
    await page.shot(join(process.env.E2E_SHOTS, "waiting-here.jpg"));
  }
  await page.ev(`${mine}.querySelector('button[aria-label^=Allow]').click()`);
  check("its button names the number and asks once more", await page.until(`${mine}.querySelector('[role=group]')?.ariaLabel === 'Allow ${secondNumber}?'`), await page.ev(`${mine}?.innerText`));
  await page.ev(`${mine}.querySelector('[role=group] button').click()`);
  await second.send("Page.bringToFront");
  await second.ready();
  check("and a yes there lets that browser in", await second.until("!document.querySelector('[data-get-in]')"));
  await second.close();

  // A container that asks first takes all places of this computer. The owner's next browser says what still works.
  for (const { id, is_here } of (await sandbox.api("GET", "/api/devices")).waiting) if (is_here) await sandbox.api("DELETE", `/api/devices/${id}`);
  const crowd = [];
  for (let n = 0; n < 3; n++) crowd.push((await raw("/api/key/ask", "POST", { host: `127.0.0.1:${sandbox.port}`, "content-type": "application/json" }, "{}")).text);
  const crowded = setInterval(() => crowd.forEach((it) => void raw("/api/key/ask", "POST", { host: `127.0.0.1:${sandbox.port}`, "content-type": "application/json" }, JSON.stringify({ key: JSON.parse(it).key }))), 2000);
  const third = await chrome.page(sandbox.base, "desktop", { key: null });
  await third.send("Page.addScriptToEvaluateOnNewDocument", { source: "localStorage.removeItem(\"nb-key\")" });
  await third.send("Page.navigate", { url: sandbox.base + "/" });
  check("behind a container that asked first, a browser says that nb open lets it in", await third.until("document.querySelector('[data-get-in=refused]')?.innerText.includes('nb open')", 10_000), await third.ev("document.body.innerText"));
  if (process.env.E2E_SHOTS) await third.shot(join(process.env.E2E_SHOTS, "refused-here.jpg"));
  const { address: wayOut } = await sandbox.api("POST", "/api/devices/link");
  await third.send("Page.navigate", { url: wayOut });
  await third.ready();
  check("and it does", await third.until("!document.querySelector('[data-get-in]')"));
  clearInterval(crowded);
  await third.close();
  await page.goto("/");

  // 3. A phone browser through Tailscale Serve sees KeyGate with a 4-digit number; computer allows it.
  const phoneProxy = await tailscaleProxy(sandbox, phone, true);
  const phonePage = await chrome.page(phoneProxy.base, "phone", { key: null });
  try {
    await phonePage.send("Page.navigate", { url: phoneProxy.base + "/" });
    check("a phone browser sees KeyGate with a 4-digit number", await phonePage.until("document.querySelector('[data-get-in=waiting]') && /^\\d{4}$/.test(document.querySelector('[data-number]')?.innerText.trim() || '')", 10_000));
    const phoneNum = await phonePage.ev("document.querySelector('[data-number]').innerText.trim()");
    check("the computer asks about the phone with the matching number", await page.until(`document.querySelector('[data-device-number]')?.innerText.trim() === ${JSON.stringify(phoneNum)}`, 10_000));
    await page.click("[data-allow-device]");
    check("a yes closes the question", await page.until("!document.querySelector('[data-device-request]')"));
    await phonePage.ready();
    check("and the phone enters NB Code by itself", await phonePage.until("document.documentElement.dataset.nbReady === '1'", 10_000));
    const phoneKey = await phonePage.ev("localStorage.getItem('nb-key')");

    // Another app/program on that SAME allowed phone is still refused until programs are allowed!
    check("another program on the allowed phone is still refused", (await from(phone, "/api/projects")).status === 403);
    check("another browser key on the allowed phone is refused", (await from(phone, "/api/projects", "GET", { key: "a".repeat(64) })).status === 401);
    check("the phone's browser key works via way_in", (await from(phone, "/api/projects", "GET", { key: phoneKey })).status === 200);
    check("the phone cannot list or manage devices", (await from(phone, "/api/devices", "GET", { key: phoneKey })).status === 403);

    // Allow programs on the phone, then verify container spoofing WITHOUT way_in is STILL refused!
    await sandbox.api("PUT", `/api/devices/${phone}/programs`, { allowed: true });
    check("programs on the phone work once enabled", (await from(phone, "/api/projects")).status === 200);
    check("a container spoofing the phone WITHOUT way_in is refused", [401, 403].includes((await from(phone, "/api/projects", "GET", { wayIn: false })).status));
    check("a container spoofing the phone + garbage X-NB-Key WITHOUT way_in is refused", [401, 403].includes((await from(phone, "/api/projects", "GET", { wayIn: false, key: "b".repeat(64) })).status));
    await sandbox.api("PUT", `/api/devices/${phone}/programs`, { allowed: false });
    check("turning programs off cuts off programs on the phone again", (await from(phone, "/api/projects")).status === 403);

    // Its program asked again just now. This is about the next device.
    const asksAbout = (device) => `document.querySelector('[data-device-request="${device}.programs"]')`;
    await page.until(asksAbout(phone), 10_000);
    // What the page hears from now on, until it is let go, comes later than what it asks for after that.
    await page.ev(`(() => {
      const fetch = window.fetch;
      window.__late = 0;
      const over = new Promise((go) => (window.__go = go));
      window.fetch = async (...asked) => {
        const answer = await fetch(...asked);
        if (String(asked[0]?.url ?? asked[0]).endsWith("/api/devices")) { window.__late++; await over; }
        return answer;
      };
      window.__asOften = () => (window.fetch = fetch);
      window.dispatchEvent(new Event("nb-devices-changed"));
    })()`);
    await page.until("window.__late === 1");
    await page.ev("window.__asOften()");
    await sandbox.api("DELETE", `/api/devices/${phone}.programs`);
    check("a no closes the question here too", await page.until("!document.querySelector('[data-device-request]')"));
    await page.ev(`(() => {
      new MutationObserver(() => (window.__again ||= Boolean(${asksAbout(phone)}))).observe(document.body, { childList: true, subtree: true });
      window.__go();
    })()`);

    // 4. Saying no to a tablet keeps it out and stops it asking.
    await from(tablet, "/api/projects");
    check("the tablet's program asks on the computer", await page.until(asksAbout(tablet), 10_000));
    check("an answer that comes late doesn't ask about the phone again", await page.ev("!window.__again"));
    await page.ev("[...document.querySelectorAll('[role=dialog] button')].find((b) => b.innerText.startsWith('Don')).click()");
    check("a no keeps the tablet out", await page.until("!document.querySelector('[data-device-request]')") && (await from(tablet, "/api/projects")).status === 403);
    check("and it can't go on asking", !(await sandbox.api("GET", "/api/devices")).waiting.some(({ is_here }) => !is_here));

    // 5. Typing pauses the popup and Escape defers it to Settings.
    // Measured in the page: on a busy computer this check itself can pause between two words.
    await page.ev(`(() => {
      const box = document.querySelector('.nb-composer-input');
      let typed = 0;
      box.addEventListener('input', () => (typed = Date.now()));
      new MutationObserver((_, seen) => {
        if (!document.querySelector('[data-device-request]')) return;
        window.__pause = Date.now() - typed;
        seen.disconnect();
      }).observe(document.body, { childList: true, subtree: true });
    })()`);
    await page.click(".nb-composer-input");
    await page.type("Half a sen");
    await from(laptop, "/api/projects");
    await page.type("tence");
    await page.until("document.querySelector('[data-device-request]')", 10_000);
    check("a question waits until nobody types", await page.ev("window.__pause >= 1400"), await page.ev("window.__pause ?? null"));
    check("and takes no words away", (await page.ev("document.querySelector('.nb-composer-input').value")) === "Half a sentence");
    await page.key("Escape");
    await page.until("!document.querySelector('[data-device-request]')");
    await page.key(",", "meta");
    await page.until("document.querySelector('[data-settings-tab=phone]')");
    await page.click("[data-settings-tab=phone]");
    const waits = `document.querySelector('[data-waiting-device^="${laptop}"]')`;
    check("a device that was put off can still be allowed in Settings", await page.until(waits, 10_000));
    await page.ev(`${waits}.querySelector('button[aria-label^=Allow]').click()`);
    check("and is in then", (await page.until(`!${waits}`)) && (await from(laptop, "/api/projects")).status === 200);

    // 6. Restart preserves allowed devices, and removing the phone cuts it off immediately.
    await sandbox.restart("SIGTERM");
    check("the yes lasts after a restart", (await from(phone, "/api/projects", "GET", { key: phoneKey })).status === 200 && (await from(tablet, "/api/projects")).status === 403);
    await sandbox.api("DELETE", `/api/devices/${phone}`);
    check("a removed phone is out immediately", (await from(phone, "/api/projects", "GET", { key: phoneKey })).status === 401);

    // 7. Old 0.13 Tailscale address without way_in gets a clear message on /api/key/ask.
    const oldAsk = await from(laptop, "/api/key/ask", "POST", { wayIn: false });
    check("an old Tailscale address without way_in tells the user to recreate it", oldAsk.status === 403 && oldAsk.text.includes("older version"), oldAsk.text);

    // 8. No key, way_in, or code appears in logs, diagnostics report, or devices.json.
    const logs = JSON.stringify(await sandbox.api("GET", "/api/logs"));
    const report = (await sandbox.api("GET", "/api/health/checks")).report;
    const diskLog = readFileSync(join(sandbox.root, "nbd.log"), "utf8");
    const devicesJson = readFileSync(join(sandbox.home, "devices.json"), "utf8");
    const secrets = [sandbox.key, sandbox.wayIn, redeemedKey, phoneKey, codeUsed].filter(Boolean);
    const leaked = secrets.filter((s) => logs.includes(s) || report.includes(s) || diskLog.includes(s) || devicesJson.includes(s));
    check("no key, way_in, or allow code appears in logs, diagnostics report, or devices.json", leaked.length === 0, leaked);
  } finally {
    await phonePage.close();
    await phoneProxy.close();
  }
}
