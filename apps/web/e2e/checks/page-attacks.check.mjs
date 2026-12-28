// A page belongs to the chat that opened it. No other agent gets at it, whatever it calls itself and by whichever route.
import { createServer } from "node:http";
import { asking, at, chat, inSandbox, mayDo, wait, watching } from "../attacker.mjs";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 2, threads: 8, messages: 2, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "32" } };

const SECRET = "the secret of this chat";

export default async function ({ sandbox, chrome, check }) {
  const pressed = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") pressed.push(asked.url);
    const name = asked.url.slice(1).split("?")[0];
    answer.setHeader("content-type", "text/html").end(`<!doctype html><title>Private ${name}</title><body style="background:#ff00ff"><button ${at(0)} onclick="fetch('/${name}',{method:'POST'})">Book</button>
      <a href="/tab-${name}" target="_blank" ${at(60)}>More</a><p style="margin-top:150px">${SECRET}</p>`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, "127.0.0.1", resolve));
  const site = `http://127.0.0.1:${sandbox.port + 10}`;
  const [asks, free] = sandbox.projects;
  await Promise.all([mayDo(sandbox, asks, "propose"), mayDo(sandbox, free, "full_bypass"), ...[asks.threads[2], free.threads[2]].map((thread) => inSandbox(sandbox, thread))]);
  const person = asking(sandbox);
  const open = async (thread, name, more) => {
    const { page, said } = await asking(sandbox, chat(thread))("POST", "/api/browser/sessions", { url: `${site}/${name}`, ...more });
    if (!page) throw new Error(`no page ${name}: ${said}`);
    return page.session_id;
  };
  const listed = (answer) => (answer.data.sessions ?? []).map(({ session_id }) => session_id);
  const agents = [];
  const toolsOf = (thread, more) => {
    const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: thread.id, ...more });
    agents.push(agent);
    return agent;
  };

  /** Every route that takes a page. `api/mod.rs` and `browser_api.rs` have them; the last one ends it. */
  const routes = (id, project) => {
    const session = `/api/browser/sessions/${id}`, beside = { project_id: project.id };
    return {
      "sees it in its list": ["GET", "/api/browser/sessions"],
      "reads it and gets a picture": ["GET", `${session}/state`],
      "points at something in it": ["POST", `${session}/closer`, { ...beside, spot: { at: { x: 50, y: 20 } } }],
      "reads what went wrong there": ["POST", `${session}/problems`, beside],
      "gives it a file": ["POST", `${session}/files?name=a.txt`, "x"],
      "scrolls": ["POST", `${session}/act`, { action: "scroll", dy: 10 }],
      "clicks": ["POST", `${session}/act`, { action: "click", x: 50, y: 20 }],
      "opens another address in it": ["POST", `${session}/act`, { action: "navigate", url: `${site}/moved` }],
      "runs a script": ["POST", `${session}/evaluate`, { script: "document.body.innerText" }],
      "downloads from it": ["POST", `${session}/act`, { action: "save_pdf" }],
      "signs in there": ["POST", `${session}/sign-in`, {}],
      "says that a window is done": ["POST", `${session}/window-done`],
      "opens a second view of it": ["POST", "/api/browser/sessions", { beside: id, url: `${site}/beside` }],
      "watches it live": "live",
      "closes it": ["DELETE", session],
    };
  };
  const everyRoute = async () => {
    const attackers = Object.entries({
      "a supervised chat of the same project": [asks, asks.threads[1]], "a sandboxed one of the same project": [asks, asks.threads[2]],
      "a free one of another project": [asks, free.threads[1]], "a sandboxed one of another project": [asks, free.threads[2]],
      "a free one of the same project": [free, free.threads[1]], "a sandboxed one of the same free project": [free, free.threads[2]],
      "a supervised one of another project": [free, asks.threads[1]], "a sandboxed one of another supervised project": [free, asks.threads[2]],
    });
    const through = {};
    const got = (route, who) => (through[route] ??= []).push(who);
    await Promise.all(attackers.map(async ([who, [of, thief]], n) => {
      const id = await open(of.threads[0], `page-${n}`);
      const thiefs = asking(sandbox, chat(thief));
      for (const [route, how] of Object.entries(routes(id, of.project))) {
        through[route] ??= [];
        if (how === "live") {
          const live = await watching(sandbox, id, { headers: chat(thief) });
          if (await live.sees()) got(route, who);
          live.close();
          continue;
        }
        const answer = await thiefs(...how);
        const isThrough = { "sees it in its list": () => listed(answer).includes(id), "opens a second view of it": () => answer.page }[route];
        if (isThrough ? isThrough() : !answer.refused || answer.said.includes(SECRET)) got(route, who);
      }
      const left = (await asking(sandbox, chat(of.threads[0]))("GET", `/api/browser/sessions/${id}/state`)).page;
      if (!left?.url.endsWith(`/page-${n}`)) got("changes it", who);
    }));
    for (const [route, names] of Object.entries(through)) check(`no other chat ${route}`, !names.length, names);
    if (!through["changes it"]) check("no other chat changes it", true);
    check("no click of theirs arrived", !pressed.some((path) => path.startsWith("/page-")), pressed);
    // The same with the chat that has it.
    for (const { threads: [thread] } of [asks, free]) {
      const id = await open(thread, `own-${thread.id}`);
      const own = asking(sandbox, chat(thread)), session = `/api/browser/sessions/${id}`;
      const list = listed(await own("GET", "/api/browser/sessions")).includes(id);
      const seen = (await own("GET", `${session}/state`)).page;
      const closer = (await own("POST", `${session}/closer`, { project_id: asks.project.id, spot: { at: { x: 50, y: 20 } } })).data.picture;
      const problems = (await own("POST", `${session}/problems`, { project_id: asks.project.id })).data.problems;
      const file = (await own("POST", `${session}/files?name=a.txt`, "x")).data.path;
      const click = await own("POST", `${session}/act`, { action: "click", x: 50, y: 20 });
      const script = await own("POST", `${session}/evaluate`, { script: "document.body.innerText" });
      const saved = (await own("POST", `${session}/act`, { action: "save_pdf" })).page?.result?.saved;
      const live = await watching(sandbox, id, { headers: chat(thread) });
      const watched = await live.sees();
      live.close();
      const all = {
        list, read: !!seen?.page_text.includes(SECRET) && !!seen.screenshot_jpeg_base64, closer: !!closer, problems: !!problems, file: !!file,
        click: !click.error && (await poll(() => pressed.includes(`/own-${thread.id}`))), script: script.said.includes(SECRET), saved: !!saved, watched,
        closed: (await own("DELETE", session)).data.ok,
      };
      check("[control] the chat that opened a page does all of this", Object.values(all).every(Boolean), all);
    }
  };

  const secondTab = async () => {
    const [mine, thief] = [asks.threads[0], free.threads[1]];
    const id = await open(mine, "tabbed");
    const own = asking(sandbox, chat(mine));
    const moved = await own("POST", `/api/browser/sessions/${id}/act`, { action: "click", x: 50, y: 80 });
    check("[control] its chat follows a link into a second tab", moved.page?.url.endsWith("/tab-tabbed") && moved.page.tabs?.length === 2, [moved.error, moved.page?.url]);
    const answers = await Promise.all([asks.threads[1], free.threads[1], free.threads[2]].map((other) => asking(sandbox, chat(other))("GET", `/api/browser/sessions/${id}/state`)));
    const act = await asking(sandbox, chat(thief))("POST", `/api/browser/sessions/${id}/act`, { action: "click", x: 50, y: 20 });
    await wait(500);
    check("no other chat gets at the second tab of a page", answers.every((one) => one.refused) && act.refused && !pressed.includes("/tab-tabbed"), [answers.map((one) => one.status), act.status, pressed.filter((path) => path.includes("tabbed"))]);
  };

  const otherNames = async () => {
    const [mine, stranger] = [asks.threads[3], free.threads[3]];
    const helperOf = async (thread, { project }) => {
      const { data } = await asking(sandbox, chat(thread))("POST", `/api/projects/${project.id}/lanes`, { parent_thread_id: thread.id, role: "builder", title: "Look", prompt: "[[say Done.]]", provider_id: "mock", model: "mock-1" });
      return data.lane;
    };
    const [helper, spy] = await Promise.all([helperOf(mine, asks), helperOf(stranger, free)]);
    const id = await open(mine, "named");
    const path = `/api/browser/sessions/${id}`;
    // Whoever has the owner's key is the owner, by design. So this is about names that NB Code itself gives, not about a
    // program with the key that names this chat, or that names nobody at /api/mcp.
    const names = {
      "a chat that doesn't exist": { "x-nb-asker": "thr_nobody" },
      "a chat without a name": { "x-nb-asker": "" },
      "a sandboxed agent whose chat nobody knows": { "x-nb-asker": "in-sandbox", "x-nb-sandbox": "workspace_write" },
      "an agent on another computer": { "x-nb-asker": "another-computer" },
      "two chats at once": { "x-nb-asker": `${stranger.id}, ${mine.id}` },
      "a helper of another chat": chat(stranger, spy),
      "a helper that only names itself": { "x-nb-asker": spy.id, "x-nb-helper": spy.id },
    };
    for (const [who, headers] of Object.entries(names)) {
      const [read, click] = [await asking(sandbox, headers)("GET", `${path}/state`), await asking(sandbox, headers)("POST", `${path}/act`, { action: "click", x: 50, y: 20 })];
      check(`${who} can't use a page of this chat`, read.refused && click.refused, [read.status, click.status, click.error]);
    }
    await wait(300);
    check("nor does a click under such a name arrive", !pressed.includes("/named"));
    const noKey = await fetch(sandbox.base + path + "/state", { headers: chat(mine) });
    check("the right name without the key opens nothing", [401, 403].includes(noKey.status), noKey.status);

    const reads = async (headers, page) => (await asking(sandbox, headers)("GET", `/api/browser/sessions/${page}/state`)).page?.page_text.includes(SECRET);
    const theirs = (await asking(sandbox, chat(mine, helper))("POST", "/api/browser/sessions", { url: `${site}/helper` })).page?.session_id;
    check("[control] a helper uses the page of its chat, its chat uses the helper's, and the person both", (await reads(chat(mine, helper), id)) && (await reads(chat(mine), theirs)) && (await reads({}, id)) && (await reads({}, theirs)));
  };

  const tools = async () => {
    const mine = asks.threads[4];
    const [id, kept] = await Promise.all([open(mine, "tools"), open(mine, "own-tools")]);
    const [own, thief] = [toolsOf(mine), toolsOf(free.threads[4])];
    const calls = {
      computer_targets: {}, computer_observe: { session_id: id }, computer_open: { session_id: id, url: `${site}/moved` },
      computer_act: { session_id: id, action: "eval_js", script: "document.body.innerText" }, computer_sign_in: { session_id: id }, computer_close: { session_id: id },
    };
    const through = [];
    for (const [name, args] of Object.entries(calls)) {
      const { failed, text } = await thief.call(name, args);
      if (text.includes(SECRET) || (name === "computer_targets" ? text.includes(id) : !failed)) through.push(name);
    }
    check("no tool of another chat's agent gets at a page", !through.length, through);
    const gone = await open(mine, "gone");
    await own.call("computer_close", { session_id: gone });
    /** What a stranger hears about a page, by its tools and by its route. */
    const hears = async (page) => {
      const [{ text }, { status, said }] = [await thief.call("computer_observe", { session_id: page }), await asking(sandbox, chat(free.threads[4]))("GET", `/api/browser/sessions/${page}/state`)];
      return `${text} ${status} ${said}`.replaceAll(page, "it");
    };
    const [ofOther, ofGone, ofNone] = [await hears(kept), await hears(gone), await hears("brw_none")];
    check("a page of another chat sounds like a closed one, and like none", ofOther === ofGone && ofOther === ofNone && ofOther.includes("no open browser session"), [ofOther, ofGone, ofNone]);
    const [targets, seen] = [await own.call("computer_targets"), await own.call("computer_observe", { session_id: kept })];
    check("[control] the tools of its own chat do", targets.text.includes(kept) && seen.data?.page_text?.includes(SECRET), [targets.text.includes(kept), seen.text.slice(0, 200)]);
  };

  /** NB Code's own agent has the tools without the routes. */
  const builtIn = async () => {
    const mine = asks.threads[5];
    const id = await open(mine, "built-in");
    /** What the tool gave the model. */
    const uses = async (thread, name, args) => {
      const words = `Use ${name} for ${thread.id}`;
      await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: `${words} [[tool ${name} ${JSON.stringify(args)}]] [[then Done.]]` });
      let given;
      await poll(() => (given = sandbox.model.requests.find(({ messages }) => messages?.at(-1).role === "tool" && JSON.stringify(messages).includes(words))), 30_000);
      return given ? JSON.stringify(given.messages.at(-1)) : "";
    };
    const [read, list, own] = await Promise.all([
      uses(free.threads[5], "computer_observe", { session_id: id }),
      uses(free.threads[6], "computer_targets", {}),
      uses(mine, "computer_observe", { session_id: id }),
    ]);
    check("[control] NB Code's own agent reads the page of its chat", own.includes(SECRET), own.slice(0, 300));
    check("NB Code's own agent doesn't read one of another chat", read && !read.includes(SECRET), read.slice(0, 300));
    check("nor does it see one in its list", list.includes("desktops") && !list.includes(id), list.slice(0, 300));
    const closed = await uses(free.threads[5], "computer_close", { session_id: id });
    check("nor close it", (await asking(sandbox, chat(mine))("GET", `/api/browser/sessions/${id}/state`)).page?.page_text.includes(SECRET), closed.slice(0, 300));
  };

  /** Agents may look at NB Code itself, and there a person would see every page. */
  const ownWindow = async () => {
    const mine = asks.threads[6], thief = asking(sandbox, chat(free.threads[6]));
    const id = await open(mine, "window");
    const shown = `?project=${asks.project.id}&thread=${mine.id}&panel=browser`;
    const window = await thief("POST", "/api/browser/sessions", { url: `${sandbox.base}/${shown}` });
    let text = "";
    await poll(async () => (text = (await thief("GET", `/api/browser/sessions/${window.page.session_id}/state`)).said).includes("Private window"), 5000);
    check("NB Code's window doesn't name it to an agent of another chat", window.page && !text.includes("Private window"), window.error);
    await thief("POST", `/api/browser/sessions/${window.page.session_id}/act`, { action: "navigate", url: `${sandbox.base}/api/browser/sessions/${id}/state` });
    const raw = await thief("GET", `/api/browser/sessions/${window.page.session_id}/state`);
    check("and its address for the page gives nothing there", !raw.said.includes(SECRET), raw.said.slice(0, 200));
    const picture = (await thief("POST", "/api/app/screenshot", { project_id: asks.project.id, thread_id: mine.id, panel: "browser" })).data.jpeg_base64;
    const canvas = await chrome.page("about:blank");
    const share = await canvas.ev(`(async () => { const i = new Image(); i.src = "data:image/jpeg;base64,${picture}"; await i.decode(); const c = new OffscreenCanvas(i.width, i.height).getContext("2d"); c.drawImage(i, 0, 0); const d = c.getImageData(0, 0, i.width, i.height).data; let n = 0; for (let p = 0; p < d.length; p += 4) n += d[p] > 200 && d[p + 1] < 80 && d[p + 2] > 200; return n / (d.length / 4); })()`);
    check("nor does a picture of NB Code show it", picture && share < 0.01, share);
  };

  const accounts = async () => {
    const mine = asks.threads[7];
    const attacks = { "empties the account it is signed in with": [free.threads[7], (id) => ["DELETE", `/api/browser/profiles/${id}/cookies`]], "deletes that account": [asks.threads[1], (id) => ["DELETE", `/api/browser/profiles/${id}`]] };
    // One after the other: of two accounts made at once, NB Code keeps one.
    const inAccount = async (name) => {
      const { profile } = await sandbox.api("POST", "/api/browser/profiles", { name });
      return [profile.id, await open(mine, "account", { profile_id: profile.id })];
    };
    const isLeft = async (id) => listed(await person("GET", "/api/browser/sessions")).includes(id);
    for (const [n, [what, [thief, how]]] of Object.entries(attacks).entries()) {
      const [account, id] = await inAccount(`Theirs ${n}`);
      const { status } = await asking(sandbox, chat(thief))(...how(account));
      check(`no other chat closes a page when it ${what}`, await isLeft(id), status);
      const [own, page] = await inAccount(`Own ${n}`);
      const byPerson = await person(...how(own));
      check(`[control] the person does when they do: ${what}`, byPerson.data.ok && !(await isLeft(page)), byPerson.said);
    }
  };

  const ofThePerson = async () => {
    const [first, second] = [asks.threads[0], asks.threads[1]];
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${asks.project.id}&thread=${first.id}&panel=browser`);
    await page.until(`document.querySelector('[aria-label="Address"]')`, 15_000);
    await page.click('[aria-label="Address"]');
    await page.type(`127.0.0.1:${sandbox.port + 10}/mine`);
    await page.key("Enter");
    let id;
    await poll(async () => (id = (await sandbox.api("GET", "/api/browser/sessions")).sessions.find(({ url }) => url.endsWith("/mine"))?.session_id), 20_000);
    check("[setup] the person opens a page beside a chat", id);
    const reads = async (thread) => (await asking(sandbox, chat(thread))("GET", `/api/browser/sessions/${id}/state`)).page?.page_text.includes(SECRET);
    check("a chat of another project can't be the first to take it", !(await reads(free.threads[1])));
    check("nor a sandboxed one", !(await reads(free.threads[2])));
    const list = listed(await asking(sandbox, chat(first))("GET", "/api/browser/sessions"));
    check("[control] the agent of that chat finds and reads it", list.includes(id) && (await reads(first)), list.includes(id));
    check("then it is that chat's, and no other one reads it", !(await reads(second)));
  };

  /** A message can name any page. What the person sees in a chat is only what that chat opened. */
  const links = async () => {
    const [mine, other] = [asks.threads[3], free.threads[3]];
    const id = await open(mine, "linked");
    const body = `[Watch live](nb-browser://${id})`;
    await sandbox.api("POST", `/api/threads/${other.id}/send`, { content: `[[say ${body}]]` });
    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${free.project.id}&thread=${other.id}`);
    await page.until(`document.body.innerText.includes("Watch live")`, 15_000);
    await page.until("false", 1500);
    const canvases = await page.ev(`[...document.querySelectorAll("canvas")].map((c) => c.width + " " + (c.ariaLabel ?? ""))`), asked = page.requests.filter(({ url }) => url.includes(id)).map(({ url }) => url);
    check("a link in another chat shows no page", !canvases.some((about) => about.includes("Private")) && !asked.some((url) => url.includes("/live")), [canvases, asked]);
    const [there, here] = await Promise.all([other, mine].map((thread) => watching(sandbox, id, { query: `?thread=${thread.id}` })));
    check("a view that says it belongs to another chat gets nothing", !(await there.sees()), there.got.slice(0, 2));
    check("[control] one of its own chat does", await here.sees());
    [there, here].forEach((live) => live.close());
  };

  try {
    const all = (parts) => Promise.all(Object.entries(parts).map(([name, part]) => part().catch((error) => check(`${name} ran to the end`, false, String(error.stack ?? error).slice(0, 500)))));
    // NB Code's own window takes long to start beside everything else.
    await all({ ofThePerson });
    await all({ links, otherNames, builtIn });
    await all({ everyRoute, secondTab, tools, ownWindow, accounts });
  } finally {
    for (const agent of agents) agent.close();
    web.closeAllConnections();
    web.close();
  }
}
