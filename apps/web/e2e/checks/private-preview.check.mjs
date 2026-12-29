// Private previews: a site on another server opens over SSH for the person only, reaches nothing but itself, and leaves nothing.
// It has an SSH server of its own, whose only door leads back to this computer. Whatever shows `PrivatePreview` may have to
// be opened first, with something marked `data-private-preview-show`.
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, readdirSync, readlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join } from "node:path";
import { sleep } from "../browser.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 2, messages: 2 };

const PAGE = (elsewhere) => `<!doctype html><title>Staging</title><body style="margin:0;font:20px sans-serif;background:#e8f1ff">
<form action="/sent" style="position:absolute;left:20px;top:20px"><input name="name" style="width:200px;height:40px"><button style="width:80px;height:44px">Send</button></form>
<a href="/away" style="position:absolute;left:20px;top:100px;width:200px;height:44px;background:#fff">Go away</a>
<select onchange="fetch('/chose?' + this.value)" style="position:absolute;left:320px;top:20px;width:160px;height:44px"><option>red<option>blue</select>
<button onclick="fetch('/said?' + confirm('Sure?\\ud800'))" style="position:absolute;left:320px;top:100px;width:160px;height:44px">Ask</button>
<a href="/tab" target="_blank" style="position:absolute;left:320px;top:160px;width:160px;height:44px;background:#fff">New tab</a>
<h1 style="position:absolute;left:20px;top:160px">Private staging</h1>
<script>(async () => {
  const goes = (work) => work.then(() => "went", () => "refused");
  const socket = (url) => new Promise((yes, no) => { const it = new WebSocket(url); it.onopen = yes; it.onerror = no; });
  const found = {
    cookie: document.cookie, stored: localStorage.length,
    self: await goes(fetch("/ok")), socket: await goes(socket("ws://" + location.host + "/socket")),
    elsewhere: [], };
  for (const at of ${JSON.stringify(elsewhere)}) {
    // Without CORS an answer can't be read, but the request is sent. The other server says whether one came.
    const answer = await fetch(at, { mode: "no-cors" }).catch(() => null);
    found.elsewhere.push(await goes(socket(at.replace("http", "ws"))));
    void answer;
  }
  await fetch("/report", { method: "POST", body: JSON.stringify(found) });
})()</script>`;

/** The processes whose command says this, without the ones that look for it. */
const running = (text) => execFileSync("ps", ["axww", "-o", "pid=,command="], { encoding: "utf8", maxBuffer: 64 << 20 })
  .split("\n").filter((line) => line.includes(text)).map((line) => ({ pid: parseInt(line, 10), line }));

export default async function ({ sandbox, chrome, check }) {
  const [{ project, threads: [thread, other] }, stranger] = sandbox.projects;
  const [sitePort, sshPort, elsewherePort] = [10, 11, 12].map((more) => sandbox.port + more);
  const host = `preview-${sandbox.port}`;
  const seen = [], strays = [];
  let report = null;
  const elsewhere = [`http://127.0.0.1:${elsewherePort}/`, `http://localhost:${elsewherePort}/`, `http://[::1]:${elsewherePort}/`];
  const site = createServer((req, res) => {
    seen.push({ url: req.url, cookie: req.headers.cookie });
    if (req.url === "/away") return res.writeHead(302, { location: elsewhere[0] }).end();
    if (req.url === "/report") {
      let body = "";
      req.on("data", (part) => (body += part)).on("end", () => { report = JSON.parse(body); res.end("ok"); });
      return;
    }
    res.setHeader("content-type", "text/html");
    if (req.url === "/start") res.setHeader("set-cookie", "own=1; HttpOnly");
    res.end(req.url === "/start" ? PAGE(elsewhere) : "<h1>Fine</h1>");
  });
  site.on("upgrade", (req, socket) => {
    seen.push({ url: req.url, cookie: req.headers.cookie });
    const accept = createHash("sha1").update(req.headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
    socket.on("error", () => {}).write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  });
  const outside = createServer((req, res) => { strays.push(req.url); res.end("You should not be here"); });
  outside.on("connect", (req, socket) => { strays.push(req.url); socket.destroy(); }).on("upgrade", (req, socket) => { strays.push(req.url); socket.destroy(); });
  await new Promise((resolve) => site.listen(sitePort, "127.0.0.1", resolve));
  await new Promise((resolve) => outside.listen(elsewherePort, resolve));

  const at = join(sandbox.root, "ssh");
  mkdirSync(at, { mode: 0o700 });
  const file = (name, text, mode = 0o600) => { writeFileSync(join(at, name), text); chmodSync(join(at, name), mode); return join(at, name); };
  for (const key of ["host", "own"]) execFileSync("ssh-keygen", ["-qt", "ed25519", "-N", "", "-f", join(at, key)]);
  file("known", `[127.0.0.1]:${sshPort} ${execFileSync("cat", [join(at, "host.pub")], { encoding: "utf8" })}`);
  const config = file("config", `Host ${host}\n  HostName 127.0.0.1\n  Port ${sshPort}\n  IdentityFile ${at}/own\n  IdentitiesOnly yes\n  UserKnownHostsFile ${at}/known\n`);
  const sshd = spawn("/usr/sbin/sshd", ["-D", "-e", "-f", file("sshd_config", `Port ${sshPort}\nListenAddress 127.0.0.1\nHostKey ${at}/host\nAuthorizedKeysFile ${at}/own.pub\nPidFile none\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n`)], { stdio: "ignore" });
  // The daemon finds this one before the real one.
  const programs = join(sandbox.home, ".local/bin");
  mkdirSync(programs, { recursive: true });
  const ssh = join(programs, "ssh");
  writeFileSync(ssh, `#!/bin/sh\nexec /usr/bin/ssh -F '${config}' "$@"\n`);
  chmodSync(ssh, 0o755);
  await sandbox.restart("SIGTERM");

  const allow = (...sites) => { const list = join(sandbox.home, "private-previews.json"); writeFileSync(list, JSON.stringify({ [project.id]: sites })); chmodSync(list, 0o600); };
  const staging = { id: "staging", label: "Staging", host, port: sitePort, path: "/start" };
  const path = `/api/projects/${project.id}/threads/${thread.id}/preview`;
  const ask = async (method, url, { body, headers } = {}) => {
    const answer = await fetch(sandbox.base + url, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers }, body: body && JSON.stringify(body) });
    return { status: answer.status, ...(await answer.json()) };
  };
  const now = async () => (await ask("GET", path)).preview;
  const chromes = () => running(`user-data-dir=${sandbox.home}/browser-sessions/preview_`).filter(({ line }) => !line.includes("--type="));
  const tunnels = () => running(`-- ${host}`);
  const folder = join(sandbox.home, "browser-sessions"); // made by the first browser
  const profiles = () => existsSync(folder) ? readdirSync(folder).filter((name) => name.startsWith("preview_")) : [];
  // NB Browser keeps its state in the profile. Chrome also has a separate socket directory.
  const temporary = new Set();
  const remember = () => {
    for (const { line } of tunnels()) temporary.add(dirname(/ -S (\S+)/.exec(line)[1]));
    const native = chromes().some(({ line }) => /^\s*\d+ (?:.*\/)?blood-browser /.test(line));
    for (const name of profiles()) {
      const profile = join(folder, name);
      temporary.add(native ? profile : dirname(readlinkSync(join(profile, "SingletonSocket"))));
    }
    return temporary.size;
  };
  const kept = () => [...profiles(), ...[...temporary].filter((path) => existsSync(path))];
  const isClean = () => poll(() => !chromes().length && !tunnels().length && !kept().length, 10_000);

  try {
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${project.id}&thread=${thread.id}&panel=browser`);
    check("a thread offers private previews", await page.until("document.querySelector('[data-private-preview-show]')"));
    await page.click("[data-private-preview-show]");
    check("without a list, it says how to allow a site", await page.until(`document.querySelector('[data-private-preview]')?.innerText.includes("private-previews.json")`));

    allow(staging, { id: "nothing", label: "Nothing", host, port: 1 }, { id: "stranger", label: "Stranger", host: `${host}-unknown`, port: 80 });
    const refusals = [
      ["a site that is not listed", 403, await ask("POST", path, { body: { service: "secret" } })],
      ["another project's chat", 404, await ask("POST", path.replace(thread.id, stranger.threads[0].id), { body: { service: "staging" } })],
      ["another project", 403, await ask("POST", `/api/projects/${stranger.project.id}/threads/${stranger.threads[0].id}/preview`, { body: { service: "staging" } })],
      ["service list from an agent", 403, await ask("GET", path, { headers: { "x-nb-asker": thread.id } })],
      ["an agent's tool", 403, await ask("POST", path, { body: { service: "staging" }, headers: { "x-nb-asker": thread.id } })],
      ["a browser that agents drive", 403, await ask("POST", path, { body: { service: "staging" }, headers: { cookie: `nb_agent_browser=${sandbox.port}` } })],
      ["someone without the key", 401, await ask("POST", path, { body: { service: "staging" }, headers: { "x-nb-key": "" } })],
      ["a website", 403, await ask("POST", path, { body: { service: "staging" }, headers: { origin: "https://example.com" } })],
      ["a port where nothing answers", 502, await ask("POST", path, { body: { service: "nothing" } })],
      ["a server that does not exist", 502, await ask("POST", path, { body: { service: "stranger" } })],
    ];
    for (const [who, status, answer] of refusals) check(`refused: ${who}`, answer.status === status && !!answer.error, answer);
    check("nothing is left of what was refused", (await now()) === null && (await isClean()));

    const began = Date.now();
    await page.until(`document.querySelector('[data-private-preview-open="staging"]')`);
    await page.click(`[data-private-preview-open="staging"]`);
    const address = "document.querySelector('[data-private-preview-address]')?.textContent.trim()";
    check("a listed site opens", await page.until(`${address} === "/start" && document.querySelector('[data-private-preview] canvas')?.width > 300`, 30_000), `${Date.now() - began} ms: ${(await page.ev(`document.querySelector('[data-private-preview]').innerText`)).replace(/\s+/g, " ")}`);
    check("its page runs", await poll(() => report, 15_000));
    check("in a browser that knows nothing of the owner", report?.cookie === "" && report?.stored === 0, report);
    check("with its own requests and web sockets", report?.self === "went" && report?.socket === "went", report);
    check("and no way to anything else", report?.elsewhere.every((went) => went === "refused") && !strays.length, { report, strays });
    check("the site gets its own cookie and never the pass", seen.some(({ cookie }) => cookie === "own=1") && !seen.some(({ cookie }) => cookie?.includes("nb_preview")), seen);
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "private-preview.jpg"));

    if (!chromes().length) throw new Error("no preview is open");
    const { line } = chromes().find(({ line }) => !/^\s*\d+ \/bin\/sh /.test(line));
    const door = line.match(/--proxy-server=http:\/\/(127\.0\.0\.1:\d+)/)?.[1];
    check("its browser has no port to control it", !!door && !line.includes("remote-debugging-port") && line.includes("remote-debugging-pipe"));
    check("nobody else gets in", (await fetch(`http://${door}/start`)).status === 403 && !seen.some(({ url }) => url === "/other"));
    const { sessions } = await ask("GET", "/api/browser/sessions");
    check("agents don't have it among their pages", sessions.length === 0, sessions);
    const watch = (headers) => new Promise((resolve) => {
      const socket = new WebSocket(`${sandbox.base.replace("http", "ws")}${path}/live?id=${headers.id}`, { headers, protocols: ["nb-code", `nb-key.${sandbox.key}`] });
      socket.onmessage = () => { socket.close(); resolve("shown"); };
      socket.onerror = () => resolve("refused");
    });
    const open = await now();
    check("pictures of it go to people only", (await watch({ id: open.id })) === "shown" && (await watch({ id: open.id, "x-nb-asker": thread.id })) === "refused" && (await watch({ id: "prv_old" })) === "refused");
    check("and only one is open in a chat", (await ask("POST", path, { body: { service: "staging" } })).status === 409);

    /** Clicks a place of the page, in its own pixels. */
    const click = async (x, y) => {
      const [left, top] = await page.ev(`(()=>{const b=document.querySelector('[data-private-preview] canvas').getBoundingClientRect();return [b.x,b.y]})()`);
      const wide = await page.ev(`(()=>{const c=document.querySelector('[data-private-preview] canvas');return c.getBoundingClientRect().width/Math.max(320,c.parentElement.getBoundingClientRect().width)})()`);
      for (const type of ["mouseMoved", "mousePressed", "mouseReleased"]) await page.send("Input.dispatchMouseEvent", { type, x: left + x * wide, y: top + y * wide, button: type === "mouseMoved" ? "none" : "left", clickCount: 1 });
      await sleep(200);
    };
    const went = (url) => poll(() => seen.some((it) => it.url === url), 5000);
    await click(400, 40);
    await page.until(`document.querySelector('[data-private-preview] [role="listbox"]')`);
    await page.click(`[data-private-preview] [role="option"]:nth-child(2)`);
    check("a dropdown can be used", await went("/chose?blue"));
    await click(400, 120);
    check("a question of the page is shown", await page.until(`document.querySelector('[data-private-preview] [role="alertdialog"]')?.innerText.includes("Sure?")`));
    await page.click(`[data-private-preview] [role="alertdialog"] button[type="submit"]`);
    check("and answered", await went("/said?true"));
    await click(400, 180);
    check("a new tab opens in the same page", await page.until(`${address} === "/tab"`), await page.ev(address));
    await page.click(`[data-private-preview] [aria-label="Back"]`);
    await page.until(`${address} === "/start"`);
    await sleep(500);
    await click(60, 40);
    for (const key of ["h", "i"]) await page.key(key);
    await page.key("Enter");
    check("clicks and keys reach the page", await page.until(`${address} === "/sent?name=hi"`), await page.ev(address));
    await page.click(`[data-private-preview] [aria-label="Back"]`);
    check("and the way back", await page.until(`${address} === "/start"`));
    await sleep(500);
    await click(60, 120);
    check("a redirect to this computer leads nowhere", (await page.until(`${address}?.startsWith("http://127.0.0.1:${elsewherePort}")`)) && seen.some(({ url }) => url === "/away") && !strays.length, { address: await page.ev(address), strays });
    if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "private-preview-refused.jpg"));

    check("an old window stops no newer preview", (await ask("DELETE", `${path}?id=prv_old`)).status === 409 && (await now())?.status === "open");
    check("nor does an agent", (await ask("DELETE", `${path}?id=${open.id}`, { headers: { "x-nb-asker": thread.id } })).status === 403);
    check("what it keeps on this computer is known", remember() === 2, [...temporary]);
    await page.click("[data-private-preview-stop]");
    check("Stop closes it", await page.until(`document.querySelector('[data-private-preview="none"]')`, 10_000));
    check("with its connection, its browser and all that it kept", (await isClean()) && !(await fetch(`http://${door}/`).then(() => true, () => false)));

    // The server gives each connection a process of its own.
    await ask("POST", path, { body: { service: "staging" } });
    execFileSync("pkill", ["-P", String(sshd.pid)]);
    check("a lost connection closes it and says so", await page.until(`document.querySelector('[data-private-preview="ended"]')?.innerText.includes("was lost")`, 20_000), (await now())?.reason);
    check("with nothing left", await isClean());

    const again = await ask("POST", path, { body: { service: "staging" } });
    check("it can be opened again", again.preview?.status === "open" && remember() === 4, again);
    allow({ ...staging, port: elsewherePort });
    check("a change to the list closes it", await poll(async () => (await now())?.status === "ended", 10_000), (await now())?.reason);
    check("and leaves nothing", (await isClean()) && !strays.length, strays);

    allow(staging);
    const own = `/api/projects/${project.id}/threads/${other.id}`;
    await ask("POST", `${own}/preview`, { body: { service: "staging" } });
    await ask("DELETE", `/api/threads/${other.id}`);
    check("a chat that is deleted takes its preview along", await isClean());

    const last = await ask("POST", path, { body: { service: "staging" } });
    // The shell that waits to clean up after Chrome names the same folder.
    const browsers = chromes().filter(({ line }) => !/^\s*\d+ \/bin\/sh /.test(line));
    check("one is open before the crash", last.preview?.status === "open" && browsers.length === 1 && tunnels().length > 0 && remember() === 6, { last, running: chromes().map(({ line }) => line.trim().slice(0, 60)) });
    await sandbox.restart("SIGKILL");
    check("a crash of NB Code ends it too", await isClean(), { chromes: chromes(), tunnels: tunnels(), kept: kept() });
    check("no page errors", page.errors.every((error) => /WebSocket|Failed to load/.test(error)), page.errors.join("; "));
  } finally {
    sshd.kill();
    site.closeAllConnections();
    site.close();
    outside.closeAllConnections();
    outside.close();
  }
}
