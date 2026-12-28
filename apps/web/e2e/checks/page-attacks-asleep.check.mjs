// A page that sleeps, or that NB Code remembers after a restart, still belongs to its chat. And what the person allowed
// there is over once it was gone.
import { createServer } from "node:http";
import { answering, asking, at, chat, inSandbox, mayDo, sites, wait, watching } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 4, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "2", NB_BROWSER_IDLE_SECS: "1" } };

const SECRET = "the secret of this chat";

export default async function ({ sandbox, check }) {
  const ordered = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") ordered.push(asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly; Max-Age=900").setHeader("content-type", "text/html")
      .end(`<!doctype html><title>Private</title><button ${at(0)} onclick="fetch('/order',{method:'POST'})">Book</button><p style="margin-top:80px">${SECRET}</p>`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const [site] = sites(sandbox.port + 10), local = `http://127.0.0.1:${sandbox.port + 10}`;
  const [asks, free] = sandbox.projects;
  await Promise.all([mayDo(sandbox, asks, "propose"), mayDo(sandbox, free, "full_bypass"), inSandbox(sandbox, free.threads[2])]);
  const mine = asks.threads[0], own = asking(sandbox, chat(mine));
  const open = async (url) => (await own("POST", "/api/browser/sessions", { url })).page.session_id;
  const isOpen = async (id) => (await sandbox.api("GET", "/api/browser/sessions")).sessions.some(({ session_id }) => session_id === id);
  const click = (id) => own("POST", `/api/browser/sessions/${id}/act`, { action: "click", x: 50, y: 20 });

  /** Everything another chat could do with a page that isn't open. The first look at one would open it. */
  const attack = async (id, doomed, when) => {
    const path = `/api/browser/sessions/${id}`, beside = { project_id: asks.project.id };
    const ways = {
      reads: ["GET", `${path}/state`], clicks: ["POST", `${path}/act`, { action: "click", x: 50, y: 20 }], reloads: ["POST", `${path}/act`, { action: "reload" }],
      "opens an address": ["POST", `${path}/act`, { action: "navigate", url: local }], "runs a script": ["POST", `${path}/evaluate`, { script: "1" }],
      "signs in": ["POST", `${path}/sign-in`, {}], "points at something": ["POST", `${path}/closer`, { ...beside, spot: { at: { x: 5, y: 5 } } }],
      "reads what went wrong": ["POST", `${path}/problems`, beside], "gives a file": ["POST", `${path}/files?name=a.txt`, "x"],
    };
    const through = [];
    let woken = false;
    for (const [who, thread] of Object.entries({ "the same project": asks.threads[1], "a free one": free.threads[1], "a sandboxed one": free.threads[2] })) {
      for (const [way, how] of Object.entries(ways)) {
        const answer = await asking(sandbox, chat(thread))(...how);
        if (!answer.refused || answer.said.includes(SECRET)) through.push(`${who} ${way}`);
        woken ||= await isOpen(id);
      }
      const live = await watching(sandbox, id, { headers: chat(thread) });
      if (await live.sees()) through.push(`${who} watches`);
      live.close();
      if (!(await asking(sandbox, chat(thread))("DELETE", `/api/browser/sessions/${doomed}`)).refused) through.push(`${who} closes`);
    }
    check(`no other chat uses a page ${when}`, !through.length, through);
    check(`or wakes it ${when}`, !woken);
    const back = await own("GET", `/api/browser/sessions/${id}/state`);
    check(`[control] its own chat wakes it ${when}`, back.page?.page_text.includes(SECRET), back.said.slice(0, 200));
  };

  try {
    const [kept, doomed] = [await open(`${local}/a`), await open(`${local}/doomed`)];
    await wait(1200);
    const signedIn = await open(site);
    const yes = await answering(sandbox, mine, click(signedIn), ["Allow everything"]);
    const again = await answering(sandbox, mine, click(signedIn));
    check("[control] after a yes to everything there, the page asks no more", yes.questions.length === 1 && !again.questions.length && (await poll(() => ordered.length === 2)), [yes.questions, again.questions, ordered]);
    await wait(1200);
    const looked = await open(`${local}/b`);
    check("[setup] the pages nobody used for longest sleep", !(await isOpen(kept)) && !(await isOpen(doomed)) && (await isOpen(signedIn)));
    await wait(1200);
    await attack(kept, doomed, "that sleeps");

    /** A click on a page that isn't open only opens it. */
    const asksAgain = async (when) => {
      check(`[setup] the page with the yes is closed ${when}`, !(await isOpen(signedIn)));
      await wait(1200);
      await own("GET", `/api/browser/sessions/${signedIn}/state`);
      const before = ordered.length;
      let back = await answering(sandbox, mine, click(signedIn));
      check(`one look is enough to go on there ${when}`, back.questions.length === 1, back.error);
      if (!back.questions.length) {
        await own("GET", `/api/browser/sessions/${signedIn}/state`);
        back = await answering(sandbox, mine, click(signedIn));
      }
      await wait(500);
      check(`it asks again before it books ${when}`, back.questions.length === 1 && ordered.length === before, [back.questions, back.error, ordered.length - before]);
    };
    await asksAgain("after it slept");
    await answering(sandbox, mine, click(signedIn), ["Allow everything"]);
    await sandbox.restart("SIGKILL");
    await attack(kept, doomed, "after NB Code crashed");
    await asksAgain("after that");

    await wait(1200);
    check("[setup] another page sleeps", !(await isOpen(looked)));
    await asking(sandbox)("GET", `/api/browser/sessions/${looked}/state`);
    const before = ordered.length;
    const blind = [await click(looked), await click(looked)]; // the first one hears that the page is new
    await wait(400);
    check("a look of the person that wakes a page is none of its agent", blind.every(({ status }) => status !== 200) && ordered.length === before, blind.map(({ status, error }) => [status, error]));
    await own("GET", `/api/browser/sessions/${looked}/state`);
    const then = await click(looked);
    check("[control] after a look of its own the agent goes on", then.status === 200 && (await poll(() => ordered.length === before + 1)), then.error);
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
