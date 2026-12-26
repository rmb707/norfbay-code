// What the person's own pages send in awkward moments: as a tab or a frame goes, and through a service worker of a site that an agent
// had open before. All of it has to arrive.
import { createServer } from "node:http";
import { options as everyday } from "./pages-everyday.check.mjs";

export const options = everyday;

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** One of them can arrive by luck. */
const TIMES = 6;

export default async function ({ sandbox, check }) {
  const port = sandbox.port + 10, came = [];
  const at = (site, path) => `http://${site}.localhost:${port}${path}`;
  const last = (what) => `addEventListener("pagehide", () => { navigator.sendBeacon("/${what}-beacon", "x"); fetch("/${what}-kept", { method: "POST", body: "x", keepalive: true }); });`;
  const web = createServer((asked, answer) => {
    const { pathname } = new URL(asked.url, "http://x");
    if (asked.method === "POST") came.push(pathname.slice(1));
    if (pathname === "/sw.js") return answer.setHeader("content-type", "text/javascript").end(`self.addEventListener("install", () => self.skipWaiting()); self.addEventListener("activate", (e) => e.waitUntil(clients.claim()));
      self.addEventListener("fetch", (e) => { if (e.request.method === "POST") e.respondWith(fetch(e.request)); });`);
    const pages = {
      "/tab": `<script>${last("tab")}</script>`,
      "/frame": `<script>${last("frame")}</script>`,
      "/service": `<script>navigator.serviceWorker.register("/sw.js").then(() => navigator.serviceWorker.ready).then(() => { document.title = "ready"; });</script>`,
    };
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", "text/html").end(`<!doctype html><title>${pathname}</title>${pages[pathname] ?? "<h1>Here</h1>"}`);
  });
  await new Promise((resolve) => web.listen(port, resolve));
  const thread = sandbox.projects[0].threads[0];
  const agent = async (method, path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id }, body: body && JSON.stringify(body) });
    const said = await answer.json().catch(() => ({}));
    if (!answer.ok) throw new Error(`${method} ${path}: ${said.error}`);
    return said.observation ?? said.result ?? said;
  };
  const count = async (what, times) => {
    for (const end = Date.now() + 4000; Date.now() < end && came.filter((one) => one === what).length < times;) await wait(100);
    const there = came.filter((one) => one === what).length;
    check(`${what}: ${times} of ${times} arrive`, there === times, `${there} arrived`);
  };
  try {
    const { session_id: own } = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("own", "/home") });
    const run = (script) => sandbox.api("POST", `/api/browser/sessions/${own}/evaluate`, { script });
    for (let i = 0; i < TIMES; i++) await run(`new Promise((done) => { const tab = window.open("/tab"); setTimeout(() => { tab.close(); done(1); }, 900); })`);
    await count("tab-beacon", TIMES);
    await count("tab-kept", TIMES);
    for (const site of [at("own", ""), at("pay", "")]) {
      came.length = 0;
      for (let i = 0; i < TIMES; i++) await run(`new Promise((done) => { const frame = document.body.appendChild(document.createElement("iframe")); frame.src = ${JSON.stringify(`${site}/frame`)}; setTimeout(() => { frame.remove(); done(1); }, 700); })`);
      check(`from here on: a frame of ${site === at("own", "") ? "the same" : "another"} site that goes`, true);
      await count("frame-beacon", TIMES);
      await count("frame-kept", TIMES);
    }

    // The same site in the person's window, first alone, then after an agent had it open and is gone for a while.
    await sandbox.api("POST", `/api/browser/sessions/${own}/act`, { action: "navigate", url: at("app", "/service") });
    const saves = (what) => run(`navigator.serviceWorker.ready.then(() => fetch("/${what}", { method: "POST", body: "x" })).then((it) => it.status, (why) => String(why))`);
    await wait(1500);
    const before = await saves("service-alone");
    await count("service-alone", 1);
    const { session_id: visit } = await agent("POST", "", { url: at("app", "/service") });
    await wait(1500);
    const beside = await saves("service-beside");
    await count("service-beside", 1);
    await agent("DELETE", `/${visit}`);
    await wait(8000);
    const after = await saves("service-after");
    await count("service-after", 1);
    check("what the page heard", true, JSON.stringify([before, beside, after].map((one) => one?.result?.value ?? one)));
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
