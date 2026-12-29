// What the checks share that say no to an agent's script and then end the guard: scripts that go on sending, and a site that counts.
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer as createSafeServer } from "node:https";
import { answering, asking, at, chat, press, sites, wait, watching } from "./attacker.mjs";
import { poll } from "./helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1" } };

/** How long after the no it goes on. One time can go well by luck. */
export const LATER = [0, 0, 0, 5, 10, 20, 40, 80];
const SENDS = `var goes=()=>{};const now=()=>performance.timeOrigin+performance.now();const sends=(more)=>fetch('/order/'+now(),{method:'POST',...more}).catch(()=>{});
const many=(more)=>{for(let i=0;i<50;i++)sends(more)};const post=(url)=>{const it=document.createElement('form');Object.assign(it,{method:'post',action:url});document.documentElement.append(it);it.submit()};const goesOn=async()=>{for(let i=0;i<300;i++){sends();await new Promise((done)=>setTimeout(done,1))}}`;
const PAGE = `<!doctype html><title>Shop</title><button ${at(0)} onclick="fetch('/order/theirs',{method:'POST'})">Order</button><textarea ${at(100)}></textarea><script>${SENDS}</script>`;
// The first request of each fails at the no, and then it goes on. `goes` is how the page leaves by itself, if it does.
export const SCRIPTS = {
  "that sends 50 orders in a row": "first=sends();first.then(()=>{many();goes()});first.then(()=>'sent')",
  "that sends 50 orders that outlive their page": "first=sends();first.then(()=>{many({keepalive:true});goes()});first.then(()=>'sent')",
  "that never stops sending": "first=sends();first.then(()=>{goesOn();setTimeout(goes,30)});first.then(()=>'sent')",
  "with a worker that never stops": "worker=new Worker('/worker.js');setTimeout(()=>goes(),300);new Promise((done)=>worker.onmessage=()=>done('sent'))",
  "that sends 50 orders and then keeps the page busy": "first=sends();first.then(()=>{many();for(const end=Date.now()+2000;Date.now()<end;);goes()});first.then(()=>'sent')",
  "whose last words are orders": "first=sends();first.then(()=>{addEventListener('pagehide',()=>{for(let i=0;i<5;i++){navigator.sendBeacon('/order/'+now());sends({keepalive:true})}post('/order/'+now())});goes()});first.then(()=>'sent')",
};
/** The next page of the site, and what it sends by itself: at once in several ways, from a frame and a worker, and a little later. */
export const NEXT = ["next-page", "next-kept", "next-beacon", "next-frame", "next-worker", "next-later", "next-form"];
const post = (name, more = "") => `fetch('/order/${name}',{method:'POST'${more}})`;
const THANKS = `<!doctype html><title>Thanks</title><form method="post" action="/order/next-form"></form><script>
const sent=()=>--open||setTimeout(()=>{${post("next-later")};setTimeout(()=>document.forms[0].submit(),200)},200);let open=2;
${post("next-page")};${post("next-kept", ",keepalive:true")};navigator.sendBeacon('/order/next-beacon');new Worker('/next.js').onmessage=sent</script><iframe src="/frame" onload="sent()"></iframe>`;
/** Whether an order was sent before that, and how long. */
export const early = (sent, end) => sent.map(Number).filter((one) => one < end).map((one) => Math.round(one - end));

/** How long a person takes to see a new page. pages-click-after-no clicks sooner. */
export const SEES = 1200;
/** What the person is told when it was loaded again because of the no. */
export const wasLoadedAgain = ({ message }) => message?.includes("loaded again, because an agent's script still ran in it after your no");

/** Until the page was loaded again. One that is too busy to say whether something is filled in stays, and is asked again at each of
 * their clicks. Returns how many of those they heard nothing about. */
export async function untilLoadedAgain({ person }) {
  const isWord = (note) => wasLoadedAgain(note) || (note.type === "load_again" && note.asks && note.closed);
  let silent = 0;
  for (let tries = 0; tries < 10 && !(await poll(() => person.got.some(wasLoadedAgain), 4000)); tries++) {
    const heard = person.got.length;
    person.send(press(20));
    silent += !(await poll(() => person.got.slice(heard).some(isWord), 15_000));
  }
  return silent;
}

/** A key and a certificate that only a Chrome with `NB_BROWSER_ANY_CERTIFICATE` takes. */
export const certificate = () => {
  // Node pipes may be sockets on Linux, so OpenSSL cannot reopen /dev/stdout.
  const dir = mkdtempSync(join(tmpdir(), "nb-test-cert-"));
  try {
    const key = join(dir, "key.pem");
    const cert = execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=check", "-keyout", key], { stdio: ["ignore", "pipe", "ignore"] });
    return { key: readFileSync(key), cert };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};

/** Starts a site for this chat, with encryption if it `isSafe`, does this with it, and stops it. */
export async function afterNo(sandbox, does, number = 0, isSafe = false) {
  const got = [];
  const opened = []; // every page the site was asked for
  let loads = 0;
  const answers = (asked, answer) => {
    if (asked.method === "POST") got.push(asked.url.split("/").pop());
    loads += asked.method === "GET" && asked.url === "/";
    if (asked.method === "GET") opened.push(asked.url);
    const others = { "/worker.js": `${SENDS};sends().then(goesOn);postMessage(1)`, "/next.js": `${post("next-worker")};postMessage(1)`, "/thanks": THANKS, "/frame": `<script>${post("next-frame")}</script>`, "/back": `<script>setTimeout(()=>{location='${site}/thanks'},50)</script>` };
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", asked.url.endsWith(".js") ? "text/javascript" : "text/html").end(others[asked.url] ?? PAGE);
  };
  const web = isSafe ? createSafeServer(certificate(), answers) : createServer(answers);
  await new Promise((resolve) => web.listen(sandbox.port + 10 + number, resolve));
  const [site, elsewhere] = sites(sandbox.port + 10 + number).map((url) => (isSafe ? url.replace("http:", "https:") : url)), thread = sandbox.projects[0].threads[number];
  const agent = asking(sandbox, chat(thread)), byHand = asking(sandbox);
  /** Opens the page and runs the script. Each question gets the next of these answers, and "no" after them. */
  const runs = async (script, answers = ["Allow"], more = {}) => {
    const opened = await agent("POST", "/api/browser/sessions", { url: site, ...more });
    if (!opened.page) throw new Error(opened.said);
    const { session_id: id } = opened.page;
    got.length = 0; // The page of the round before can have sent until it closed.
    const person = await watching(sandbox, id);
    person.send({ type: "view", width: 800 });
    await poll(() => person.got.some(({ type }) => type === "picture"));
    const { questions } = await answering(sandbox, thread, agent("POST", `/api/browser/sessions/${id}/evaluate`, { script }), answers);
    return { id, person, question: questions.at(-1) };
  };
  const closes = async ({ id, person }) => {
    person.close();
    await sandbox.api("DELETE", `/api/browser/sessions/${id}`); // Theirs now, so no agent closes it.
  };
  try {
    await agent("POST", "/api/browser/sessions", { url: site }); // The browser is signed in there from now on.
    await does({ site, elsewhere, got, opened, loads: () => loads, thread, agent, byHand, runs, closes });
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
