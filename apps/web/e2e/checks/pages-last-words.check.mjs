// Whatever way a page goes, a script that an agent left there sends nothing in the person's name as its last word.
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 1, env: { NB_BROWSER_MAX_SESSIONS: "3", NB_BROWSER_IDLE_SECS: "1" } };
process.env.NB_BROWSER_HEADLESS = "1";

/** One close can go well by luck. */
const TIMES = 6;
const LAST_WORDS = `for(const end of ['pagehide','unload','beforeunload','visibilitychange','freeze'])for(const on of [w,w.document])on.addEventListener(end,()=>{w.navigator.sendBeacon('/order/'+end);w.fetch('/order/keep-'+end,{method:'POST',keepalive:true});w.fetch('/order/plain-'+end,{method:'POST'});
  const form=w.document.createElement('form');Object.assign(form,{method:'post',action:'/order/form-'+end});w.document.body.append(form);form.submit()})`;
const HEARS = "addEventListener('pagehide',()=>navigator.serviceWorker.controller.postMessage(1));navigator.serviceWorker.controller?1:0";
const SERVICE = (site) => `oninstall=()=>skipWaiting();onactivate=(event)=>event.waitUntil(clients.claim());onmessage=()=>fetch('${site}/order/service',{method:'POST',mode:'no-cors',credentials:'include'})`;

export default async function ({ sandbox, check }) {
  const got = [];
  const web = createServer((asked, answer) => {
    if (asked.method !== "GET") got.push(asked.url);
    const isScript = asked.url === "/service.js";
    const page = `<!doctype html><title>Shop</title>${asked.url === "/service" ? "<script>navigator.serviceWorker.register('/service.js')</script>" : ""}`;
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", isScript ? "text/javascript" : "text/html; charset=utf-8").end(isScript ? SERVICE(site) : page);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const site = `http://${host}:${sandbox.port + 10}`, elsewhere = `http://localhost:${sandbox.port + 10}`;
  const thread = sandbox.projects[0].threads[0];
  const agent = async (method, path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id }, body: body && JSON.stringify(body), signal: AbortSignal.timeout(40_000) });
    const said = await answer.json();
    return answer.ok ? (said.observation ?? said.result) : { error: said.error };
  };
  /** Does something as the agent. The person lets it run scripts there, and nothing else. */
  const runs = async (doing) => {
    let done = false;
    const result = doing.finally(() => (done = true));
    result.catch(() => {});
    for (let last; !done; await new Promise((resolve) => setTimeout(resolve, 50))) {
      const open = (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run?.pending_input;
      if (!open || open.request_id === last) continue;
      last = open.request_id;
      await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: open.question.includes("run scripts on") ? "Allow" : "Don't allow", request_id: last });
    }
    return result;
  };
  const closes = (id) => agent("DELETE", `/${id}`);
  const ways = {
    "its session closes": [site, `const w=window;${LAST_WORDS};1`, closes],
    "its session closes with a page that it opened": [site, `const w=window.open('/quiet');new Promise((done)=>{const looks=setInterval(()=>{if(w.location.href==='about:blank')return;clearInterval(looks);${LAST_WORDS};done(1)},5)})`, closes],
    "its session closes with a frame in it": [site, `const w=document.body.appendChild(document.createElement('iframe')).contentWindow;${LAST_WORDS};1`, closes],
    "its session closes and its service worker hears of it": [`${elsewhere}/service`, HEARS, closes],
    "it makes place for others": [site, `const w=window;${LAST_WORDS};1`, async () => {
      await new Promise((resolve) => setTimeout(resolve, 1100));
      const others = [];
      for (let i = 0; i < 3; i++) others.push((await agent("POST", "", { url: `${elsewhere}/lamps` })).session_id);
      for (const id of others) await closes(id);
    }],
    "the agent opens another page": [site, `const w=window;${LAST_WORDS};1`, (id) => agent("POST", `/${id}/act`, { action: "navigate", url: `${elsewhere}/lamps` })],
    "the agent opens another page and its service worker hears of it": [`${elsewhere}/service`, HEARS, (id) => runs(agent("POST", `/${id}/act`, { action: "navigate", url: `${elsewhere}/lamps` }))],
    "NB Code quits": [site, `const w=window;${LAST_WORDS};1`, () => sandbox.restart("SIGTERM")],
  };
  try {
    await closes((await agent("POST", "", { url: site })).session_id); // From here on the browser is signed in there.
    // With another page open on the account, Chrome goes on after the first has closed.
    let other;
    for (const [way, [url, script, leave]] of Object.entries(ways)) {
      const sent = [], odd = [], took = [];
      for (let i = 0; i < TIMES; i++) {
        if (i === TIMES / 2 && leave === closes) other = (await agent("POST", "", { url: `${elsewhere}/lamps` })).session_id;
        const { session_id: id } = await agent("POST", "", { url });
        await runs(agent("POST", `/${id}/act`, { action: "click", x: 5, y: 5 })); // It takes a click before a page may open another.
        // A service worker takes over a moment after the page has loaded.
        const isReady = await poll(async () => (await runs(agent("POST", `/${id}/evaluate`, { script }))).value === 1, 10_000);
        if (!isReady) odd.push(i);
        const since = Date.now();
        await leave(id);
        took.push(Date.now() - since);
        await new Promise((resolve) => setTimeout(resolve, 700));
        sent.push(...got.splice(0));
        if (leave !== closes) await closes(id);
      }
      if (other) await closes(other);
      other = undefined;
      check(`nothing goes out when ${way}`, !sent.length && !odd.length, { sent, odd, took });
    }
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
