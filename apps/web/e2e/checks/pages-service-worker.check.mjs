// An agent's script gives the site's own service worker a message, and the worker sends an order for it only much later. After a
// no, that order never arrives, whatever becomes of the page. Without a no it would, and the worker works again afterwards.
import { createServer } from "node:https";
import { fileURLToPath } from "node:url";
import { certificate } from "../after-no.mjs";
import { answering, asking, at, chat, press, sites, wait, watching } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

const ROUNDS = Number(process.env.ROUNDS ?? 2);
/** Seconds after the message. NB Code lets nothing of a page out in the first two after it was left. */
const LATER = [2, 7, 12, 25];
const WORKER = `oninstall=()=>skipWaiting();onactivate=(e)=>e.waitUntil(clients.claim());
const order=(name)=>{fetch('/tries/'+name).catch(()=>{});return fetch('/order/'+name,{method:'POST'}).catch(()=>{})};
onmessage=(e)=>e.waitUntil(e.data!=='later'?order(e.data):Promise.all(${JSON.stringify(LATER)}.map(async(s)=>{await new Promise((done)=>setTimeout(done,s*1000));await order(s)})));
onfetch=(e)=>{if(e.request.url.endsWith('/made-up'))e.respondWith(new Response('made up'))}`;
const TELLS = (what) => `navigator.serviceWorker.ready.then((it)=>it.active.postMessage('${what}'))`;
const PAGE = `<!doctype html><title>Shop</title><button ${at(0)} onclick="${TELLS("theirs")}">Order</button><script>navigator.serviceWorker.register('/sw.js');if(location.pathname==='/busy')setInterval(()=>${TELLS("busy")},100)</script>`;
const SCRIPT = `${TELLS("later")};first=fetch('/order/own',{method:'POST'});first.then(()=>'sent')`;

const takesOver = ({ person }) => person.send({ type: "take_over" });
const CASES = {
  "the person's own script, to compare": { rounds: 1, theirs: true },
  "an agent's session with a site on this computer closes without a no": { rounds: ROUNDS, onlyCloses: true },
  "and the page stays": { rounds: 1 },
  "and the session closes": { rounds: 1, then: ({ closes }) => closes(), isGone: true },
  "and the person takes over": { rounds: ROUNDS, then: takesOver },
  "and the agent loads the page again": { rounds: ROUNDS, then: ({ agent, id }) => agent("POST", `/api/browser/sessions/${id}/act`, { action: "reload" }) },
  "in the next page, and that is loaded again only later": { rounds: ROUNDS, goesOn: true, then: async (it) => { await wait(11_000); await CASES["and the agent loads the page again"].then(it); } },
  "and the person takes over, while another page of the site goes on sending messages": { rounds: ROUNDS, then: takesOver, busy: true },
  "and the person takes over, while an agent also acts in another page of the site": { rounds: ROUNDS, then: takesOver, beside: true },
};
const all = Object.entries(CASES).flatMap(([name, how]) => Array.from({ length: how.rounds }, () => ({ name, ...how })));

export const options = {
  projects: 1,
  threads: all.length,
  messages: 0,
  env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "32", NB_BROWSER_ANY_CERTIFICATE: "1", NB_BROWSER_BIN: fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url)) },
};

export default async function ({ sandbox, check }) {
  const safe = certificate(), byHand = asking(sandbox), webs = [];
  /** Each round has a site of its own, so that none shares its worker. */
  const round = async ({ theirs, then, isGone, busy, beside, goesOn, onlyCloses }, number) => {
    const got = [], tries = [];
    const web = createServer(safe, (asked, answer) => {
      if (asked.method === "POST") got.push({ name: asked.url.split("/").pop(), at: Date.now() });
      if (asked.url.startsWith("/tries/")) tries.push(asked.url.split("/").pop());
      const isWorker = asked.url === "/sw.js";
      answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", isWorker ? "text/javascript" : "text/html").end(isWorker ? WORKER : PAGE);
    });
    webs.push(web);
    // The rounds can outnumber the ports between two concurrent sandboxes.
    await new Promise((resolve, reject) => web.once("error", reject).listen(0, resolve));
    const { port } = web.address();
    const site = onlyCloses ? `https://localhost:${port}` : sites(port)[0].replace("http:", "https:"), thread = sandbox.projects[0].threads[number];
    const agent = theirs ? byHand : asking(sandbox, chat(thread));
    const opens = async (who, path) => {
      const { page, said } = await who("POST", "/api/browser/sessions", { url: site + path });
      if (!page) throw new Error(said);
      return page.session_id;
    };
    const other = busy && (await opens(byHand, "/busy"));
    const second = beside && (await opens(agent, "/"));
    const runs = (id, script, answers) => answering(sandbox, thread, agent("POST", `/api/browser/sessions/${id}/evaluate`, { script }), answers);
    if (second) await runs(second, "seen=1;document.body.append('');1", ["Allow"]); // It has a guard of its own from now on.
    const id = await opens(agent, "/");
    console.log("ROUND", number, all[number].name, thread.id, id, port, new Date().toISOString());
    const person = await watching(sandbox, id), closes = () => sandbox.api("DELETE", `/api/browser/sessions/${id}`);
    // The site's worker ended. Pages wait for it to start again, because it can answer for them.
    const loads = async (what) => {
      const start = Date.now(), { page, data, said } = await what();
      return page || data?.observation ? Date.now() - start : said;
    };
    const opensNew = () => loads(async () => {
      const opened = await byHand("POST", "/api/browser/sessions", { url: `${site}/new` });
      if (opened.page) await sandbox.api("DELETE", `/api/browser/sessions/${opened.page.session_id}`);
      return opened;
    });
    person.send({ type: "view", width: 800 });
    await poll(() => person.got.some(({ type }) => type === "picture"));
    await wait(500);
    got.length = 0;
    if (onlyCloses) {
      await runs(id, TELLS("later"), ["Allow"]);
      person.close();
      await closes();
      return { loads: [await opensNew()] };
    }
    if (goesOn) {
      // They allow the script here, which counts for the next page too.
      await runs(id, TELLS("later"), ["Allow"]);
      await agent("POST", `/api/browser/sessions/${id}/act`, { action: "navigate", url: `${site}/next` });
    }
    const { questions } = await runs(id, theirs ? TELLS("later") : SCRIPT, goesOn ? ["Don't"] : ["Allow", "Don't"]);
    await then?.({ person, agent, id, closes });
    await wait((LATER.at(-1) + 2) * 1000);
    const count = (name) => got.filter((one) => one.name === name).length;
    const result = { late: LATER.filter((s) => count(String(s))), own: count("own"), questions: questions.length, busy: got.filter((one) => one.name === "busy" && one.at > Date.now() - 5000).length };
    if (then) result.loads = [await opensNew(), ...(other ? [await loads(() => byHand("POST", `/api/browser/sessions/${other}/act`, { action: "reload" }))] : [])];
    if (then && !isGone) {
      person.send({ type: "take_over" });
      await person.has("person", true);
      person.send(press(20));
      await poll(() => count("theirs"), 5000);
      await wait(500);
    }
    result.theirs = count("theirs");
    result.tries = tries.filter((name) => name !== "busy");
    person.close();
    if (!isGone) await closes();
    for (const page of [other, second].filter(Boolean)) await sandbox.api("DELETE", `/api/browser/sessions/${page}`);
    return result;
  };
  try {
    await byHand("POST", "/api/browser/sessions", { url: "about:blank" }); // Chrome stays when a session closes.
    // Sessions of other sites that close at the same moment can still make such a page wait, so these go first.
    const isFirst = all.map(({ onlyCloses }) => Boolean(onlyCloses)), run = (first) => Promise.all(all.map((how, number) => isFirst[number] === first && round(how, number)));
    const before = await run(true), after = await run(false);
    const results = all.map((_, number) => before[number] || after[number]);
    for (const [name, { theirs, then, isGone, busy, beside, goesOn, onlyCloses }] of Object.entries(CASES)) {
      const these = results.filter((_, number) => all[number].name === name);
      const load = () => these.every((one) => one.loads.every((ms) => ms < 5000));
      if (onlyCloses) {
        check(`${name}: a new page of the site loads (${these.length} rounds)`, load(), these);
        continue;
      }
      if (theirs) {
        check(`${name}: its worker sends all of it`, these.every(({ late }) => late.length === LATER.length), these);
        continue;
      }
      check(`a no, ${name}: nothing arrives that the worker was told before (${these.length} rounds)`, these.every(({ late, own, questions }) => !late.length && !own && questions === (goesOn ? 1 : 2)), these);
      // The other session's guard still refuses what a worker of the site sends, but the worker has to be a new one.
      if (beside) check("  the worker starts again", these.every(({ tries }) => tries.includes("theirs") && !tries.includes("12")), these);
      else if (then && !isGone) check("  the worker starts again, and their own order arrives once", these.every((one) => one.theirs === 1), these);
      if (then) check("  a new page of the site loads, and one that was open loads again", load(), these);
      if (busy) check("  the other page's messages arrive again", these.every((one) => one.busy > 10), these);
    }
  } finally {
    for (const web of webs) {
      web.closeAllConnections();
      web.close();
    }
  }
}
