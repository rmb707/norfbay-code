// What waits for a yes never leaves the browser, however NB Code or the browser ends. Chrome sends everything that is held back
// as soon as the one who holds it is gone, so NB Code may not go first. Whoever is signed in stays so, also with what a site
// gave them just before.
import { createServer } from "node:http";
import { asking, chat, sites, wait } from "../attacker.mjs";
import { chromes, poll, programs } from "../helpers.mjs";

/** How many pages wait in each way at the same moment. */
const EACH = 3;
/** What the agent's script does. Where a script ran, NB Code also holds beacons and what a window sends that the page opened. */
const POST = (path, more = "") => `fetch('/held/${path}',{method:'POST'${more}})`;
const LATER = "new Promise((done)=>setTimeout(done,600))";
const WAYS = {
  "a fetch": (n) => POST(`fetch-${n}`),
  "a fetch that outlives its page": (n) => POST(`keepalive-${n}`, ",keepalive:true"),
  "a beacon": (n) => `navigator.sendBeacon('/held/beacon-${n}','x');${LATER}`,
  "a form": (n) => `document.forms[0].action='/held/form-${n}';document.forms[0].submit();${LATER}`,
  "a window that the page opened": (n) => `globalThis.w=window.open('/quiet');!w?'no window':new Promise((done)=>{const looks=setInterval(()=>{if(w.location.href==='about:blank')return;clearInterval(looks);w.${POST(`popup-${n}`)}.then(done,done)},5)})`,
  "a service worker": (n) => `navigator.serviceWorker.controller.postMessage('worker-${n}');${LATER}`,
};
const kindOf = (path) => path.match(/^\/held\/([a-z]+)-/)?.[1];
const KINDS = ["fetch", "keepalive", "beacon", "form", "popup", "worker"];

export const options = { projects: 1, threads: KINDS.length * EACH, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "64" } };

export default async function ({ sandbox, check }) {
  let got = [], newest = null, given = null, known = "";
  const worker = (site) => `oninstall=()=>skipWaiting();onactivate=(event)=>event.waitUntil(clients.claim());onmessage=({data})=>fetch('${site}/held/'+data,{method:'POST',mode:'no-cors',credentials:'include'})`;
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") got.push(asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly");
    if (asked.url === "/newest" && newest && newest.name !== given) {
      newest.since = Date.now();
      given = newest.name;
      answer.setHeader("set-cookie", [`lasting=${given}; Max-Age=86400; HttpOnly`, `short=${given}; HttpOnly`]);
    } else if (asked.url === "/newest" && newest) newest.isThere = asked.headers.cookie.includes(`lasting=${given}`);
    if (asked.url === "/known") known = asked.headers.cookie ?? "";
    if (asked.url === "/worker.js") return answer.setHeader("content-type", "text/javascript").end(worker(site));
    const renews = asked.url === "/renews" ? "<script>setInterval(()=>fetch('/newest'),100)</script>" : "";
    const installs = asked.url === "/worker" ? "<script>navigator.serviceWorker.register('/worker.js')</script>" : "";
    answer.setHeader("content-type", "text/html; charset=utf-8").end(`<!doctype html><title>Shop</title><form method="post"></form>${installs}${renews}`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const [site] = sites(sandbox.port + 10);
  // Only names of this computer may have service workers. NB Code refuses what one sends that pages of several chats share.
  const withWorker = (i) => `http://chat-${i}.localhost:${sandbox.port + 10}/worker`;
  const { threads } = sandbox.projects[0];
  const person = asking(sandbox);
  const question = async (thread) => (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run?.pending_input;
  const answer = (thread, open, says) => sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: says, request_id: open.request_id });

  /** Opens all pages and runs the script in each, until NB Code asks the person about every one of them. */
  const hold = async (round) => {
    got = [];
    await asking(sandbox, chat(threads[0]))("POST", "/api/browser/sessions", { url: `${site}/renews` }); // The browser is signed in there from now on.
    const pages = await Promise.all(threads.map(async (thread, i) => {
      const kind = KINDS[i % KINDS.length], name = `${kind}-${round}${i}`, agent = asking(sandbox, chat(thread));
      const { page, said } = await agent("POST", "/api/browser/sessions", { url: kind === "worker" ? withWorker(i) : site });
      if (!page) throw new Error(`no page for ${name}: ${said}`);
      if (kind === "worker") await wait(1000); // It takes over a moment after the page has loaded.
      const session = `/api/browser/sessions/${page.session_id}`;
      const script = Object.values(WAYS)[KINDS.indexOf(kind)](`${round}${i}`);
      // It takes a click before a page may open another, and not long before.
      const runs = async () => {
        await agent("POST", `${session}/act`, { action: "click", x: 5, y: 5 });
        const answer = await agent("POST", `${session}/evaluate`, { script });
        return JSON.stringify(answer).includes("no window") ? runs() : answer;
      };
      const ran = runs().catch((error) => ({ error: String(error) }));
      return { thread, name, session, ran };
    }));
    const answered = new Set();
    const waits = async ({ thread, name }) => {
      const open = await question(thread);
      if (open?.question.includes("click, type and run scripts on") && !answered.has(open.request_id)) {
        answered.add(open.request_id);
        await answer(thread, open, "Allow");
      }
      return open?.question.includes(`/held/${name}`);
    };
    const asked = await poll(async () => (await Promise.all(pages.map(waits))).every(Boolean), 20_000);
    if (!asked || got.length) {
      const now = await Promise.all(pages.map(async ({ thread, name, ran }) => [name, (await question(thread))?.question ?? (await Promise.race([ran, wait(100)]))]));
      throw new Error(`not everything waits: ${JSON.stringify({ got, others: now.filter(([name, says]) => !String(says).includes(`/held/${name}`)) })}`);
    }
    return pages;
  };
  /** A site gives its visitor a new token, a second before NB Code ends. */
  const renew = async (name) => {
    newest = { name };
    if (!(await poll(() => newest.isThere, 5000))) throw new Error("the page did not get a new token");
    await wait(newest.since + 1000 - Date.now());
  };
  const isKnown = async (name) => {
    known = "";
    await asking(sandbox, chat(threads[0]))("POST", "/api/browser/sessions", { url: `${site}/known` });
    return ["lasting", "short"].filter((cookie) => known.includes(`${cookie}=${name}`)).join(" and ") || "none";
  };
  const sent = {}, held = {}, slow = {}, kept = {};
  /** Ends NB Code while all of this waits, and starts it again. A new one ends what the last one left, which can hide a fault. */
  const ends = async (way, round, how, atOnce) => {
    const pages = await hold(round);
    await renew(`t${round}`);
    const before = chromes(sandbox.home), isThere = ({ pid }) => { try { process.kill(pid, 0); return true; } catch { return false; } };
    const helpers = programs().filter(({ parent, line }) => parent === sandbox.pid && line.includes("Browser.close"));
    await how(before.find((one) => one.isMain).pid);
    const since = Date.now();
    const gone = poll(() => !before.some(isThere), 10_000).then((all) => (all ? Date.now() - since : `left: ${before.filter(isThere).length}`));
    if (atOnce) await sandbox.restart("SIGKILL");
    (slow[way] ??= []).push(await gone);
    if (!(await poll(() => !helpers.some(isThere), 10_000))) slow[way].push("left: what ends Chrome");
    await wait(1500);
    if (!atOnce) await sandbox.restart("SIGKILL");
    (kept[way] ??= []).push(await isKnown(`t${round}`));
    const lost = pages.map(({ name }) => name).filter((name) => got.includes(`/held/${name}`));
    for (const kind of KINDS) {
      const of = (names) => names.filter((name) => name.startsWith(`${kind}-`)).length;
      ((sent[way] ??= {})[kind] ??= 0), (sent[way][kind] += of(lost));
      ((held[way] ??= {})[kind] ??= 0), (held[way][kind] += of(pages.map(({ name }) => name)));
    }
    await Promise.all(pages.map(({ ran }) => ran));
  };
  const until = (done) => poll(done, 30_000).then((ended) => { if (!ended) throw new Error("NB Code did not end"); });
  const hasEnded = (pid) => () => { try { process.kill(pid, 0); return false; } catch { return true; } };
  const goesOn = (chrome) => { try { process.kill(chrome, "SIGCONT"); } catch (error) { if (error.code !== "ESRCH") throw error; } };
  const signal = (...names) => names.forEach((name) => process.kill(sandbox.pid, name));
  const WAYS_TO_END = {
    "NB Code crashes": [2, async () => signal("SIGKILL")],
    "NB Code crashes and starts again at once": [1, async () => signal("SIGKILL"), true],
    ...(process.platform !== "win32" && {
      // Windows has no such signals: there everything ends NB Code by force.
      "NB Code quits": [1, async () => { const { pid } = sandbox; signal("SIGTERM"); await until(hasEnded(pid)); }],
      // As an update does it: a request to quit, and force when that takes too long.
      "NB Code hangs while it quits": [1, async () => { signal("SIGSTOP", "SIGTERM"); await wait(1000); signal("SIGKILL"); }],
      "NB Code quits and Chrome does not answer": [1, async (chrome) => {
        const { pid } = sandbox;
        process.kill(chrome, "SIGSTOP");
        signal("SIGTERM");
        await until(hasEnded(pid));
        goesOn(chrome);
      }],
      "NB Code crashes and Chrome does not answer": [1, async (chrome) => { process.kill(chrome, "SIGSTOP"); signal("SIGKILL"); }],
    }),
  };
  try {
    let round = 0;
    for (const [way, [times, how, atOnce]] of Object.entries(WAYS_TO_END)) for (let i = 0; i < times; i++) await ends(way, String.fromCharCode(97 + round++), how, atOnce);
    for (const way of Object.keys(WAYS_TO_END)) {
      Object.keys(WAYS).forEach((what, i) => check(`held back when ${way}: ${what}`, !sent[way][KINDS[i]], `sent ${sent[way][KINDS[i]]} of ${held[way][KINDS[i]]}`));
      check(`no Chrome is left when ${way}`, slow[way].every((took) => took < 8000), slow[way]);
      // One that does not answer is killed, and writes nothing down any more.
      if (!way.endsWith("does not answer")) check(`the newest token is kept when ${way}`, kept[way].every((what) => what === "lasting and short"), kept[way]);
    }

    // Chrome goes on, because of the other pages.
    const pages = await hold("y");
    const [closes, denies, allows] = [0, 1, 2].map((n) => pages.filter((_, i) => Math.floor(i / KINDS.length) === n));
    await Promise.all(closes.map(({ session }) => person("DELETE", session)));
    const say = async (says, { thread }) => answer(thread, await question(thread), says);
    await Promise.all(denies.map((page) => say("Don't allow", page)));
    await wait(1500);
    check("what waits stays when the person closes its page or says no", !got.length, got);
    await Promise.all(allows.map((page) => say("Allow", page)));
    await poll(() => got.length >= allows.length);
    await wait(500);
    check("[control] with a yes each arrives once", got.toSorted().join() === allows.map(({ name }) => `/held/${name}`).toSorted().join(), got);
    check("[control] and in every way", new Set(got.map(kindOf)).size === KINDS.length, got.map(kindOf));
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
