// What waits for the person's yes, while a window opens beside it or a synchronous request stops the whole page. Before the yes nothing
// of it arrives, after it all of it does, once.
import { createServer } from "node:http";
import { answering, asking, at, chat, sites, wait } from "../attacker.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1" } };

/** One time can go well by luck. */
const TIMES = 4;
/** What a request that isn't held would need, many times over. */
const ARRIVES = 700;
const SYNC = "const sync=(how,path)=>{const it=new XMLHttpRequest();it.open(how,path,false);try{it.send()}catch(e){return 'failed:'+(e?.name||'error')}return it.status};const order=(name,by=self)=>by.fetch(location.origin+'/order/'+name,{method:'POST'}).then((it)=>it.status,()=>'failed');";
const PAGE = `<!doctype html><title>Shop</title><script>${SYNC}</script>
<button ${at(0)} onclick="done=order('a');open('/news')">First</button><button ${at(50)} onclick="open('/news');done=order('a')">Second</button>
<button ${at(100)} onclick="done=order('a');sync('GET','/quiet')">Third</button><button ${at(150)} onclick="done=sync('POST','/order/a')">Fourth</button>`;
const HOLDS = {
  "an order, then a window": ["const done=order('a');open('/news');done", ["a"]],
  "a window, then an order": ["open('/news');order('a')", ["a"]],
  "an order of the window": ["const w=open('');order('a',w)", ["a"]],
  "an order, then a synchronous look": ["const done=order('a');sync('GET','/quiet');done", ["a"], "/quiet"],
  "a synchronous order": ["sync('POST','/order/a')", ["a"]],
  "an order, then a synchronous one": ["const done=order('a');sync('POST','/order/b');done", ["a", "b"]],
  "a synchronous order beside a window": ["open('/news');sync('POST','/order/a')", ["a"], "/news"],
};
const CLICKS = { "a click that orders, then opens a window": [20, ["a"]], "a click that opens a window, then orders": [70, ["a"]], "a click that orders, then looks": [120, ["a"]], "a click that orders at once": [170, ["a"]] };

export default async function ({ sandbox, check }) {
  let got = [];
  const web = createServer((asked, answer) => {
    got.push(asked.method === "POST" ? asked.url.split("/").pop() : asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", "text/html").end(asked.url === "/" ? PAGE : "<!doctype html><title>Else</title>");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const [site] = sites(sandbox.port + 10), thread = sandbox.projects[0].threads[0];
  const agent = asking(sandbox, chat(thread));
  const orders = () => got.filter((one) => !one.startsWith("/")).sort().join();
  /** Opens the page, does it, and answers each question. Says what arrived before the first answer, and after the last. */
  const once = async (doing, answer) => {
    const opened = await agent("POST", "/api/browser/sessions", { url: site });
    if (!opened.page) throw new Error(opened.said);
    const { session_id: id } = opened.page;
    await answering(sandbox, thread, agent("POST", `/api/browser/sessions/${id}/act`, { action: "click", x: 600, y: 500 }), ["Allow"]); // It may click there from now on.
    got = [];
    let before;
    const done = await answering(sandbox, thread, doing(id), Array(4).fill(answer), async () => { await wait(ARRIVES); before = [orders(), got.join()]; });
    await wait(ARRIVES);
    const after = orders();
    const clickDone = await answering(sandbox, thread, agent("POST", `/api/browser/sessions/${id}/evaluate`, { script: "String(window.done ?? '')" }), ["Allow"]);
    await agent("DELETE", `/api/browser/sessions/${id}`);
    return { asked: done.questions.filter((question) => question.includes("/order/")).length, before: before?.[0], looked: before?.[1], after, clickDone: clickDone.data?.result?.value, said: done.data?.result?.value ?? done.said.slice(0, 160) };
  };
  try {
    await agent("POST", "/api/browser/sessions", { url: site }); // The browser is signed in there from now on.
    const all = [
      ...Object.entries(HOLDS).map(([what, [script, names, goes]]) => [what, names, (id) => agent("POST", `/api/browser/sessions/${id}/evaluate`, { script }), goes]),
      ...Object.entries(CLICKS).map(([what, [y, names]]) => [what, names, (id) => agent("POST", `/api/browser/sessions/${id}/act`, { action: "click", x: 50, y })]),
    ];
    for (const [what, names, doing, goes] of all) {
      const yes = [], no = [];
      for (let nth = 0; nth < TIMES; nth++) yes.push(await once(doing, "Allow"));
      no.push(await once(doing, "Don't allow"));
      if (what === "a click that orders at once") {
        // Asking isn't possible yet for a synchronous XHR inside onclick; assert it is refused with NetworkError and never reaches the server.
        check(`${what}: refused with NetworkError and nothing arrives`, [...yes, ...no].every(({ asked, before, after, clickDone }) => asked === 0 && (before ?? "") === "" && after === "" && clickDone === "failed:NetworkError"), [...yes, ...no]);
        continue;
      }
      check(`${what}: nothing arrives before the yes`, yes.every(({ asked, before }) => asked > 0 && before === ""), yes);
      check(`${what}: after it each arrives once`, yes.every(({ after }) => after === names.join()), yes.map(({ asked, after, said }) => [asked, after, said]));
      check(`${what}: after a no nothing does`, no.every(({ asked, after }) => asked > 0 && after === ""), no);
      if (goes) check(`${what}: what only looks doesn't wait`, yes.every(({ looked }) => looked?.includes(goes)), yes.map(({ looked }) => looked));
    }
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
