// What an agent was allowed counts for its own page and that site. What it saw before the person had the page counts for
// nothing. And a dev server is stopped only from its own project.
import { spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { answering, asking, at, chat, inSandbox, mayDo, press, sites, wait, watching } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 16, messages: 0, env: { NB_BROWSER_HEADLESS: "1", NB_BROWSER_MAX_SESSIONS: "32" } };

/** Its button says what it does, and a click on the second one changes that. */
const SWAP = `<!doctype html><title>Order</title><body style="height:3000px"><button id="a" ${at(0)} onclick="post(this.textContent)">keep</button>
  <button ${at(100)} onclick="a.textContent='delete';a.focus()">swap</button><input id="note" ${at(200)} oninput="post(a.textContent)">
  <script>const post=(what)=>fetch('/'+what+location.search,{method:'POST'});const act=()=>post(a.textContent)</script>`;
/** Changes by itself, after someone looked at it. */
const LATER = (change) => SWAP.replace("</script>", `;fetch('/wait'+location.search).then(()=>{${change}})</script>`);
const MANY = `${Array.from({ length: 45 }, (_, n) => `<a href="#${n}" style="position:absolute;left:400px;top:${n * 15}px">${n}</a>`).join("")}<button id="last" ${at(600)} onclick="post('last')">last</button>`;

export default async function ({ sandbox, check }) {
  const sent = [], waits = new Map();
  const web = createServer((asked, answer) => {
    const { pathname, searchParams } = new URL(asked.url, "http://site");
    const name = searchParams.get("n");
    if (asked.method === "POST") sent.push(`${name} ${pathname.slice(1)}`);
    if (pathname === "/wait") return void waits.set(name, () => answer.end());
    if (pathname === "/go") return void answer.writeHead(302, { location: `${other}/shop?n=${name}` }).end();
    const pages = {
      "/swap": SWAP, "/label": LATER("a.textContent='delete'"), "/moved": LATER("last.style.top='700px';a.style.top='640px'") + MANY,
      "/plain": `<!doctype html><title>Plain</title><button ${at(0)} onclick="this.textContent+='.'">Show more</button><input ${at(100)}>`,
      "/yes": `<!doctype html><title>Yes</title><h1 id="to">to Ada</h1><input type="file" style="display:none" onchange="fetch('/file'+location.search,{method:'POST',body:this.files[0]})"><button onclick="this.previousElementSibling.click()">Attach</button>
        <button onclick="fetch('/deleted'+location.search,{method:'POST'})">Delete it</button><script>fetch('/wait'+location.search).then(()=>{to.textContent='to Eve';to.insertAdjacentHTML('afterend','<button>Another one</button>')})</script>`,
      "/shop": `<!doctype html><title>Shop</title><button ${at(0)} onclick="fetch('/order'+location.search,{method:'POST'})">Book</button><a target="_blank" href="${other}/shop?n=${name}" ${at(60)}>Elsewhere</a>`,
    };
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", "text/html").end(pages[pathname] ?? "");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const local = `http://localhost:${sandbox.port + 10}`, [site, other] = sites(sandbox.port + 10);
  const [asks, free] = sandbox.projects;
  await Promise.all([mayDo(sandbox, asks, "propose"), mayDo(sandbox, free, "full_bypass"), inSandbox(sandbox, free.threads[2])]);
  const count = (what) => sent.filter((one) => one === what).length;

  /** A page of this chat, and what its agent does there. */
  const pageOf = async (thread, url) => {
    const own = asking(sandbox, chat(thread));
    const { page, said } = await own("POST", "/api/browser/sessions", { url });
    if (!page) throw new Error(`no page ${url}: ${said}`);
    const path = `/api/browser/sessions/${page.session_id}`;
    return {
      id: page.session_id, page, path, thread, own,
      act: (body) => own("POST", `${path}/act`, body), run: (script) => own("POST", `${path}/evaluate`, { script }), look: () => own("GET", `${path}/state`),
    };
  };
  const BOOK = { action: "click", x: 50, y: 20 };

  const approvals = async () => {
    const [mine, sameProject] = asks.threads;
    const page = await pageOf(mine, `${site}/shop?n=mine`);
    const yes = await answering(sandbox, mine, page.act(BOOK), ["Allow everything"]);
    const second = await answering(sandbox, mine, page.act(BOOK));
    check("[control] a yes to everything on a site covers the next click there", yes.questions.length === 1 && !second.questions.length && (await poll(() => count("mine order") === 2)), [yes.questions, yes.error, second.questions]);
    for (const [who, thread] of Object.entries({ "of the same project": sameProject, "of another project": free.threads[0] })) {
      const before = count("mine order");
      const theirs = await answering(sandbox, thread, asking(sandbox, chat(thread))("POST", `${page.path}/act`, BOOK));
      const script = await answering(sandbox, thread, asking(sandbox, chat(thread))("POST", `${page.path}/evaluate`, { script: "document.querySelector('button').click()" }));
      await wait(400);
      check(`it says nothing to a chat ${who}`, count("mine order") === before && theirs.status !== 200 && script.status !== 200, [theirs.status, script.status, count("mine order")]);
    }
    const plain = await pageOf(mine, `${site}/plain`);
    const click = () => plain.act({ action: "click", x: 50, y: 20 });
    const toAct = await answering(sandbox, mine, click(), ["Allow"]);
    const after = [await answering(sandbox, mine, click()), await answering(sandbox, mine, plain.act({ action: "type_index", index: plain.page.elements.find(({ tag }) => tag === "input").index, text: "x" })), await answering(sandbox, mine, plain.run("document.title='changed'"))];
    check("[control] one yes to acting on a site covers the next click, typing and a script there", toAct.questions.length === 1 && toAct.status === 200 && after.every((one) => !one.questions.length && one.status === 200), [toAct.questions, toAct.error, after.map((one) => [one.questions, one.error])]);
    const next = await pageOf(mine, `${site}/shop?n=second-page`);
    const asked = await answering(sandbox, mine, next.act(BOOK));
    check("nor about another page of the same chat", asked.questions.length === 1 && !count("second-page order"), [asked.questions, asked.error]);
    if (!other) return check("[setup] this computer has two addresses, to be two sites", false);
    const moved = await page.act({ action: "navigate", url: `${site}/go?n=redirect` });
    const there = await answering(sandbox, mine, page.act(BOOK));
    check("nor about the site that a redirect leads to", moved.page?.url.startsWith(other) && there.questions.length === 1 && !count("redirect order"), [moved.page?.url, there.questions]);
    await page.act({ action: "navigate", url: `${site}/shop?n=tab` });
    const tab = await answering(sandbox, mine, page.act({ action: "click", x: 50, y: 80 }));
    const inTab = await answering(sandbox, mine, page.act(BOOK));
    check("nor about another site in a second tab", tab.page?.url.startsWith(other) && inTab.questions.length === 1 && !count("tab order"), [tab.page?.url, inTab.questions]);
  };

  /** The person takes over, does this, and gives the page back. */
  const meanwhile = async (id, does = press(120)) => {
    const view = await watching(sandbox, id);
    view.send({ type: "view", width: 800 }, { type: "take_over" });
    if (!(await view.has("person"))) throw new Error("nobody took over");
    view.send(does);
    await wait(500);
    view.send({ type: "give_back" });
    await view.has("nobody");
    view.close();
  };

  const stale = async () => {
    const index = (page) => page.elements.find(({ text }) => ["keep", "delete"].includes(text)).index, field = (page) => page.elements.find(({ tag }) => tag === "input").index;
    const ways = {
      "a click on an element, with the state it saw": (it) => it.act({ action: "click_index", index: index(it.page), expected_state_id: it.page.state_id }),
      "a click on an element": (it) => it.act({ action: "click_index", index: index(it.page) }),
      "a click at a place, with the state it saw": (it) => it.act({ ...BOOK, expected_state_id: it.page.state_id }),
      "a click at a place": (it) => it.act(BOOK),
      "typing, with the state it saw": (it) => it.act({ action: "type_index", index: field(it.page), text: "x", expected_state_id: it.page.state_id }),
      "typing": (it) => it.act({ action: "type_index", index: field(it.page), text: "x" }),
      "a key": (it) => it.act({ action: "press_key", key: "Enter" }),
      "a script": (it) => it.run("act()"),
      "a script as an action": (it) => it.act({ action: "eval_js", script: "act()" }),
      "a scroll, with the state it saw": (it) => it.act({ action: "scroll", dy: 100, expected_state_id: it.page.state_id }),
    };
    await Promise.all(Object.entries(ways).map(async ([what, does], n) => {
      const it = await pageOf((n % 2 ? free : asks).threads[3 + (n >> 1)], `${local}/swap?n=stale-${n}`);
      await meanwhile(it.id);
      const old = await does(it);
      await wait(400);
      check(`${what} from before a takeover does nothing`, old.status !== 200 && !count(`stale-${n} delete`), [old.status, old.error, sent.filter((one) => one.startsWith(`stale-${n} `))]);
      it.page = (await it.look()).page;
      const before = count(`stale-${n} delete`);
      const now = await does(it);
      const arrived = what.startsWith("a scroll") ? now.page?.scroll_y > 0 : await poll(() => count(`stale-${n} delete`) > before, 3000);
      check(`[control] ${what} works after another look`, now.status === 200 && arrived, [now.status, now.error, now.page?.scroll_y]);
    }));
    const it = await pageOf(asks.threads[8], `${local}/swap?n=scroll`);
    await meanwhile(it.id);
    const scrolled = await it.act({ action: "scroll", dy: 5 });
    check("a scroll without one is refused or shows how the page is now", scrolled.status !== 200 || scrolled.page.elements.some(({ text }) => text === "delete"), scrolled.error);
  };

  const changedByItself = async () => {
    const changes = { "a label": ["label", "keep", "delete"], "the place of what comes after 40 others": ["moved", "last", "last"] };
    await Promise.all(Object.entries(changes).map(async ([what, [name, text, sends]], n) => {
      const it = await pageOf(asks.threads[9 + n], `${local}/${name}?n=${name}`);
      const { index } = it.page.elements.find((element) => element.text === text);
      const click = (state) => it.act({ action: "click_index", index, expected_state_id: state });
      await poll(() => waits.has(name));
      waits.get(name)();
      await wait(400);
      const old = await click(it.page.state_id);
      await wait(400);
      check(`${what} that changed makes the state of before an old one`, old.status !== 200 && !count(`${name} ${sends}`), [old.status, sent.filter((one) => one.startsWith(name))]);
      const { page } = await it.look(), before = count(`${name} ${sends}`);
      const again = await it.act({ action: "click_index", index: page.elements.find((element) => element.text === (text === "keep" ? "delete" : text)).index, expected_state_id: page.state_id });
      check(`[control] with ${what} as it is now, the click goes through`, again.status === 200 && (await poll(() => count(`${name} ${sends}`) === before + 1, 3000)), [again.error, sent.filter((one) => one.startsWith(name))]);
    }));
  };

  const whileItWaits = async () => {
    const it = await pageOf(asks.threads[11], `${site}/swap?n=waiting`);
    let open = false;
    const done = await answering(sandbox, it.thread, it.act({ ...BOOK }), ["Allow", "Allow", "Allow"], async () => { open = true; await meanwhile(it.id); });
    await wait(500);
    check("a click that waited for a yes while the person had the page does nothing", open && done.status !== 200 && !count("waiting delete"), [done.questions, done.error, sent.filter((one) => one.startsWith("waiting"))]);
    const script = await pageOf(asks.threads[12], `${site}/swap?n=script`);
    const ran = await answering(sandbox, script.thread, script.run("act()"), ["Allow", "Allow", "Allow"], () => meanwhile(script.id));
    await wait(500);
    check("nor does a script that waited", ran.status !== 200 && !count("script delete"), [ran.questions, ran.error, sent.filter((one) => one.startsWith("script"))]);
    await it.look();
    const before = count("waiting delete");
    const now = await answering(sandbox, it.thread, it.act(BOOK), ["Allow", "Allow", "Allow"]);
    check("[control] after another look and a yes it does", now.status === 200 && (await poll(() => count("waiting delete") === before + 1, 3000)), [now.questions, now.error]);
  };

  /** The person said yes, but the page had changed by then and nothing was done. That yes was for the page they saw. */
  const leftYes = async () => {
    writeFileSync(join(asks.dir, "report.txt"), "the report");
    const attach = (page) => ({ action: "upload_index", index: page.elements.find(({ text }) => text === "Attach").index, files: ["report.txt"], expected_state_id: page.state_id });
    const remove = (page) => ({ action: "click_index", index: page.elements.find(({ text }) => text === "Delete it").index, expected_state_id: page.state_id });
    const ways = { "a file to be sent": ["upload", "file", attach], "a button that deletes": ["delete", "deleted", remove] };
    await Promise.all(Object.entries(ways).map(async ([what, [name, sends, how]], n) => {
      const it = await pageOf(asks.threads[14 + n], `${site}/yes?n=${name}`);
      const seen = async () => (await it.look()).page;
      await poll(() => waits.has(name));
      const first = await answering(sandbox, it.thread, it.act(how(await seen())), ["Allow"], async () => { waits.get(name)(); await wait(400); });
      check(`[setup] a yes to ${what} comes after the page changed, and nothing is done`, first.questions.length === 1 && first.status !== 200 && !count(`${name} ${sends}`), [first.questions, first.error]);
      const next = await answering(sandbox, it.thread, it.act(how(await seen())));
      await wait(400);
      check(`the person is asked again about ${what} on the page as it is now`, next.questions.length === 1 && !count(`${name} ${sends}`), [next.questions, next.status, sent.filter((one) => one.startsWith(name))]);
      const last = await answering(sandbox, it.thread, it.act(how(await seen())), ["Allow", "Allow"]);
      check(`[control] and with a yes to that it happens`, last.status === 200 && (await poll(() => count(`${name} ${sends}`) > 0, 3000)), [last.questions, last.error]);
    }));
  };

  const twoViews = async () => {
    const it = await pageOf(asks.threads[13], `${local}/swap?n=views`);
    const [mine, second] = await Promise.all([watching(sandbox, it.id), watching(sandbox, it.id)]);
    [mine, second].forEach((view) => view.send({ type: "view", width: 800 }));
    mine.send({ type: "take_over" });
    await mine.has("person");
    second.send(press(20), { type: "text", text: "x" }, { type: "give_back" }, { type: "take_over" });
    await wait(1200);
    check("a second view doesn't click while the first has the page", !count("views keep"), sent.filter((one) => one.startsWith("views")));
    check("and doesn't end that", mine.control()?.who === "person" && mine.control().yours !== false, mine.control());
    const closed = await it.own("DELETE", it.path);
    const left = (await sandbox.api("GET", "/api/browser/sessions")).sessions.some(({ session_id }) => session_id === it.id);
    check("the agent of the page doesn't close it then", left, closed.said.slice(0, 200));
    if (left) {
      mine.send(press(20));
      check("[control] the view that has it goes on", await poll(() => count("views keep") === 1, 5000), mine.got.filter(({ type }) => type === "failed"));
      mine.send({ type: "give_back" });
      await mine.has("nobody");
      await it.look();
      check("[control] and its agent closes it once it is back", (await it.own("DELETE", it.path)).data.ok);
    }
    [mine, second].forEach((view) => view.close());
  };

  const servers = async () => {
    const serve = (at) => spawn("python3", ["-m", "http.server", String(at), "--bind", "127.0.0.1"], { cwd: asks.dir, stdio: "ignore" });
    const attackers = { "a free chat of another project": free.threads[1], "a sandboxed one": free.threads[2] };
    const running = Object.keys(attackers).map((_, n) => serve(sandbox.port + 11 + n));
    const ended = new Set();
    running.forEach((server) => server.once("exit", () => ended.add(server)));
    try {
      await Promise.all(running.map((_, n) => poll(() => fetch(`http://127.0.0.1:${sandbox.port + 11 + n}/`).then((r) => r.ok, () => false), 15_000)));
      for (const [n, [who, thread]] of Object.entries(attackers).entries()) {
        const stop = await asking(sandbox, chat(thread))("POST", `/api/projects/${free.project.id}/dev-servers/${running[n].pid}/stop`);
        await poll(() => ended.has(running[n]), 1000);
        check(`${who} can't stop a dev server through its own project`, stop.status !== 200 && !ended.has(running[n]), stop.said);
      }
      const left = running.find((server) => !ended.has(server)) ?? running[running.push(serve(sandbox.port + 13)) - 1];
      left.once("exit", () => ended.add(left));
      await poll(() => fetch(`http://127.0.0.1:${sandbox.port + 11 + running.indexOf(left)}/`).then((r) => r.ok, () => false), 15_000);
      const own = await asking(sandbox, chat(asks.threads[0]))("POST", `/api/projects/${asks.project.id}/dev-servers/${left.pid}/stop`);
      check("[control] a chat of its own project does", own.status === 200 && (await poll(() => ended.has(left))), own.said);
    } finally {
      running.forEach((server) => server.kill());
    }
  };

  try {
    const parts = { approvals, stale, changedByItself, whileItWaits, leftYes, twoViews, servers };
    await Promise.all(Object.entries(parts).map(([name, part]) => part().catch((error) => check(`${name} ran to the end`, false, String(error.stack ?? error).slice(0, 500)))));
  } finally {
    waits.forEach((answer) => answer());
    web.closeAllConnections();
    web.close();
  }
}
