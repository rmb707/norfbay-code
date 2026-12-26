// What ordinary pages send while nobody is asked about anything: everything has to arrive, whoever opened the page.
import { createServer } from "node:http";
import { options as besideOwner } from "./sign-in-by-hand.check.mjs";

import { fileURLToPath } from "node:url";
export const options = { ...besideOwner, env: { ...besideOwner.env, NB_REAL_CHROME_BIN: fileURLToPath(new URL("../popup-chrome.sh", import.meta.url)) } };

const PARTS = ["page", "worker", "through-service", "service", "beacon", "frame", "inner-frame", "same-frame"];

export default async function ({ sandbox, check }) {
  const port = sandbox.port + 10, came = new Set();
  const at = (site, path) => `http://${site}.localhost:${port}${path}`;
  const web = createServer((asked, answer) => {
    const { pathname, searchParams } = new URL(asked.url, "http://x");
    const who = searchParams.get("who");
    if (asked.method === "POST") came.add(pathname.slice(1) + " " + who);
    const again = (part) => `setInterval(() => fetch("/${part}?who=${who}", { method: "POST", body: "x" }).catch(() => {}), 700);`;
    const scripts = {
      "/worker.js": again("worker"),
      "/sw.js": `self.addEventListener("install", () => self.skipWaiting()); self.addEventListener("activate", (e) => e.waitUntil(clients.claim()));
        self.addEventListener("fetch", (e) => { if (e.request.url.includes("/through-service")) e.respondWith(fetch(e.request.url, { method: "POST", body: "x" })); });
        self.addEventListener("message", (e) => e.waitUntil(fetch("/service?who=" + e.data, { method: "POST", body: "x" })));`,
    };
    if (scripts[pathname]) return answer.setHeader("content-type", "text/javascript").end(scripts[pathname]);
    const pages = {
      "/top": `<iframe src="${at("pay-" + who, "/outer?who=" + who)}"></iframe><iframe src="/same?who=${who}"></iframe><script>${again("page")}
        new Worker("/worker.js?who=${who}"); setInterval(() => navigator.sendBeacon("/beacon?who=${who}", "x"), 700);
        navigator.serviceWorker.register("/sw.js").then(() => navigator.serviceWorker.ready).then((it) => { ${again("through-service")} setInterval(() => it.active.postMessage("${who}"), 700); });</script>`,
      "/outer": `<iframe src="${at("bank-" + who, "/inner?who=" + who)}"></iframe><script>${again("frame")}</script>`,
      "/inner": `<script>${again("inner-frame")}</script>`,
      "/same": `<script>${again("same-frame")}</script>`,
    };
    answer.setHeader("content-type", "text/html").end(`<!doctype html><title>${pathname}</title><h1>Here</h1>${pages[pathname] ?? ""}`);
  });
  await new Promise((resolve) => web.listen(port, resolve));
  const agent = async (path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, {
      method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": sandbox.projects[0].threads[0].id }, body: JSON.stringify(body),
    });
    return answer.json();
  };
  const all = async (what, who) => {
    for (const end = Date.now() + 9000; Date.now() < end && PARTS.some((part) => !came.has(`${part} ${who}`));) await new Promise((r) => setTimeout(r, 200));
    const missing = PARTS.filter((part) => !came.has(`${part} ${who}`));
    check(`${what}: all that it sends arrives`, !missing.length, missing.join(", "));
  };
  try {
    const seen = await agent("", { url: at("alone", "/top?who=alone") });
    await all("an agent's page that nothing was done on", "alone");
    const { session_id: own } = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("own", "/top?who=own") });
    await all("the person's page", "own");
    const opens = (url, how) => sandbox.api("POST", `/api/browser/sessions/${own}/evaluate`, { script: `void window.open(${JSON.stringify(url)}, "_blank"${how}); 1` });
    await opens(at("tab", "/top?who=tab"), `, "noopener"`);
    await all("a tab of theirs that no page opened", "tab");
    await opens(at("popup", "/top?who=popup"), "");
    await all("a tab that their page opened", "popup");
    await agent("", { url: at("beside", "/top?who=beside") });
    await all("an agent's page beside the person's window", "beside");
    came.clear();
    await all("and the person's page after that", "own");
    await all("and their other tab", "tab");
    if (seen.error) check("the first page opened", false, seen.error);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
