// With NB Browser as the one to use, Chrome does what it can't, and the agent hears why. An account is open in one of them
// at a time and stays signed in when that changes.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { networkInterfaces, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

const file = (name) => fileURLToPath(new URL(`../${name}`, import.meta.url));
// NB Code takes only the very program that was checked.
const program = join(mkdtempSync(join(tmpdir(), "nb-engine-")), "blood-browser.mjs");
writeFileSync(program, `#!/usr/bin/env node\nimport ${JSON.stringify(file("blood-browser.mjs"))};\n`, { mode: 0o755 });
const sum = createHash("sha256").update(readFileSync(program)).digest("hex");
export const options = { projects: 1, threads: 1, messages: 1, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_BROWSER_BIN: program, NB_BROWSER_TRIES: sum, NB_REAL_CHROME_BIN: file("hidden-chrome.sh") } };

export default async function ({ sandbox, check }) {
  const { base, home, port, projects } = sandbox;
  // It changes with every visit, as many sites do. Whoever comes with an old one is signed out, except for two pages at once.
  let token = 0;
  const orders = [];
  const pages = {
    "/film": ["text/html", "<title>Film</title><video width=480 height=270></video>"],
    "/small-film": ["text/html", "<title>Small film</title><video width=120 height=68></video>"],
    "/paper.pdf": ["application/pdf", "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj 3 0 obj<</Type/Page/MediaBox[0 0 300 300]/Parent 2 0 R>>endobj\ntrailer<</Root 1 0 R>>\n"],
    "/large": ["text/html", "<title>Large</title><script>throw new RangeError('Page memory limit exceeded')</script>"],
    "/drawn": ["text/html", "<title>Drawn</title><script>throw new DOMException(\"Failed to execute 'postMessage' on 'Worker': Value could not be cloned.\", 'DataCloneError')</script>"],
    "/later": ["text/html", "<title>Later</title><button onclick=\"document.body.append(Object.assign(document.createElement('video'),{width:480,height:270}))\">Play</button>"],
  };
  const site = createServer((request, answer) => {
    if (request.method === "POST") return orders.push(request.url) && setTimeout(() => answer.end(), 1500);
    const shows = pages[request.url];
    if (shows) return answer.setHeader("content-type", shows[0]).end(shows[1]);
    const has = Number(/session=(\d+)/.exec(request.headers.cookie)?.[1]), isKnown = has > 0 && has >= token - 1;
    if (request.url === "/in" || (isKnown && has === token)) answer.setHeader("set-cookie", `session=${++token}; Path=/; HttpOnly; Max-Age=9999`);
    answer.setHeader("content-type", "text/html; charset=utf-8");
    answer.end(`<title>${request.url === "/in" || isKnown ? "Ada" : "Nobody"}</title><script>
      const token = "ü\\ud800</script".concat(">"); // no valid text, and it ends a script
      if (location.pathname === "/in") localStorage.token = token;
      if (localStorage.token === token) document.title += " with a token";</script>`);
  });
  await new Promise((resolve) => site.listen(port + 10, resolve));
  // No agent has to ask for anything on this computer's own address.
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const at = (path) => (path.startsWith("/") ? `http://${host}:${port + 10}${path}` : path);
  const { project, threads: [thread] } = projects[0];
  const works = (autonomy_policy) => sandbox.api("PATCH", `/api/projects/${project.id}`, { default_provider: "mock", default_model: "mock-1", default_effort: "high", autonomy_policy });
  const question = async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run?.pending_input;
  const answers = async (answer) => {
    await poll(question);
    const asked = await question();
    await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer, request_id: asked?.request_id });
    return asked?.question;
  };
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: base, NB_CODE_HOME: home, HOME: home, NB_CODE_THREAD_ID: thread.id });
  const open = async (path, more = {}) => (await agent.call("computer_open", { url: at(path), ...more })).data ?? {};
  const look = async (page) => (await agent.call("computer_observe", { session_id: page.session_id })).data ?? {};
  const act = (page, action, more = {}) => agent.call("computer_act", { session_id: page.session_id, action, ...more });
  const close = (page) => agent.call("computer_close", { session_id: page.session_id });
  const account = async (name) => (await sandbox.api("POST", "/api/browser/profiles", { name })).profile.id;
  /** The programs that run on accounts of this sandbox. The stand-in has a Chrome of its own behind it. */
  const running = () => execFileSync("ps", ["axww", "-o", "command"], { encoding: "utf8", maxBuffer: 64 << 20 }).split("\n")
    .filter((line) => line.includes(`--user-data-dir=${home}`) && !line.includes("--type=") && !/^\/bin\/sh|headless-shell/.test(line))
    .map((line) => (line.includes("serve --cdp") ? "NB Browser" : line.includes("/nb-browser") ? "" : "Chrome")).filter(Boolean);
  const says = (page) => [page.browser, page.title, page.load_error, page.notice].filter(Boolean).join(" | ");
  const signedIn = (page) => page.title === "Ada with a token";
  try {
    await works("full_bypass");
    const first = await open("/in");
    check("a page opens in NB Browser, and the agent hears that", first.browser === "NB Browser" && signedIn(first), says(first));
    const second = await open("/"), other = await open("/", { profile_id: await account("Other") });
    check("another page of the account is in the same one, and signed in", second.browser === "NB Browser" && signedIn(second), says(second));
    check("another account has one of its own, and isn't", other.browser === "NB Browser" && other.title === "Nobody" && running().join() === "NB Browser,NB Browser", [says(other), running()]);
    await close(other);

    // The person fills in one page while the agent wants something in the other that only Chrome can do.
    const live = new WebSocket(`${base.replace("http", "ws")}/api/browser/sessions/${first.session_id}/live`, ["nb-code", `nb-key.${sandbox.key}`]), notes = [];
    live.onmessage = ({ data }) => typeof data === "string" && notes.push(JSON.parse(data));
    await new Promise((opened, failed) => ((live.onopen = opened), (live.onerror = failed)));
    const inFirst = async (script) => (await sandbox.api("POST", `/api/browser/sessions/${first.session_id}/evaluate`, { script })).result?.value;
    live.send(JSON.stringify({ type: "take_over" }));
    const has = await poll(() => notes.findLast(({ type }) => type === "control")?.who === "person");
    await inFirst("window.filledIn = 'half'");
    const early = await act(second, "save_pdf");
    const left = [await inFirst("window.filledIn"), await inFirst("window.filledIn")];
    check("the pages stay while the person uses one, and the agent hears what went wrong", has && early.failed && /Page\.printToPDF/.test(early.text) && !/in Chrome/.test(early.text) && running().join() === "NB Browser", [has, early.text, running()]);
    check("nor does what they do next load theirs again", left.join() === "half,half", left);
    live.send(JSON.stringify({ type: "give_back" }));
    await poll(() => notes.findLast(({ type }) => type === "control")?.who !== "person");
    live.close();

    const pdf = await act(second, "save_pdf");
    check("what it can't do is not done, and the agent hears that its page is in Chrome now", /in Chrome.*was not done/s.test(pdf.text), pdf.text);
    const moved = await look(second);
    // What this one stored doesn't go along: only the real one writes it where NB Code looks (`browser_storage.rs`).
    check("there it is still signed in, with the reason", /^Chrome, because NB Browser can't .*Page\.printToPDF/.test(moved.browser) && moved.title.startsWith("Ada"), says(moved));
    check("both pages moved, and the account is open in one browser", running().join() === "Chrome", running());
    check("where it works", /\.pdf/.test((await act(second, "save_pdf")).text));
    const firstAgain = await look(first);
    check("the other page heard it as well", /in Chrome/.test(firstAgain.notice) && signedIn(firstAgain), says(firstAgain));

    await close(first);
    await close(second);
    check("nothing runs without a page", await poll(() => running().length === 0), running());
    const back = await open("/");
    check("the next page is in NB Browser again, still signed in", back.browser === "NB Browser" && signedIn(back), says(back));

    const { session_id: own } = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("/") });
    const beside = await look(back);
    const listed = (await sandbox.api("GET", "/api/browser/sessions")).sessions.find(s => s.session_id === own);
    check("the window streams NB Browser without moving the agent's page", listed?.mode === "window" && beside.browser === "NB Browser" && signedIn(beside) && running().join() === "NB Browser", [says(beside), running()]);
    await sandbox.api("POST", `/api/browser/sessions/${own}/window-done`);
    await close(back);
    check("and closes with it", await poll(() => running().length === 0), running());
    const last = await open("/");
    check("afterwards NB Browser has the account again", last.browser === "NB Browser" && signedIn(last), says(last));
    await close(last);

    for (const [path, what] of Object.entries({ "/film": "videos", "/paper.pdf": "PDF files", "/large": "pages as large as this one", "/drawn": "what a worker of this page draws" })) {
      const page = await open(path);
      check(`what NB Browser shows wrong opens in Chrome by itself: ${path}`, page.browser === `Chrome, because NB Browser can't show ${what} yet` && page.url === at(path) && !page.notice && running().join() === "Chrome", says(page));
      await close(page);
    }
    const film = await open("/small-film"), leads = await act(film, "navigate", { url: at("/film") });
    check("a small one is decoration, and an address that leads to a film goes on in Chrome", film.browser === "NB Browser" && /Chrome, because NB Browser can't show videos/.test(leads.text) && /"title": "Film"/.test(leads.text), [says(film), leads.text]);
    await close(film);
    const later = await open("/later");
    await act(later, "click", { index: later.elements[0].index });
    const seen = await look(later);
    check("one that comes later moves the page, and the agent hears that", later.browser === "NB Browser" && /^Chrome, because NB Browser can't show videos/.test(seen.browser) && /in Chrome/.test(seen.notice), says(seen));
    await close(later);

    const ours = await open(base);
    check("NB Code itself opens in NB Browser", ours.browser === "NB Browser" && ours.url.startsWith(base) && running().join() === "NB Browser", says(ours));
    await close(ours);
    const goes = await open("/"), led = await act(goes, "navigate", { url: base });
    const arrived = await look(goes);
    check("navigation to NB Code stays in NB Browser", !led.failed && goes.browser === "NB Browser" && arrived.browser === "NB Browser" && arrived.url?.startsWith(base) && running().join() === "NB Browser", [says(arrived), led.failed]);
    await close(goes);

    const page = await open("/");
    await act(page, "eval_js", { script: "void fetch('/once',{method:'POST'})" });
    await works("propose");
    const attempt = act(page, "eval_js", { script: "fetch('/twice',{method:'POST'})" });
    const permission = await answers("Don't allow");
    const stops = await attempt, there = await look(page);
    check("a supervised agent is refused in the existing NB Browser", permission?.includes("click, type and run scripts") && stops.failed && there.browser === "NB Browser" && signedIn(there) && running().join() === "NB Browser", [permission, stops.failed, says(there)]);
    check("only the request before supervision went out, exactly once", orders.splice(0).join() === "/once", orders);
    const waits = act(page, "eval_js", { script: "fetch('/held',{method:'POST'}).then(() => 'sent', () => 'stopped')" });
    check("the site permission does not allow a POST", (await answers("Allow"))?.includes("click, type and run scripts") && await poll(async () => (await question())?.question.includes("/held")) && !orders.length, [await question(), orders]);
    const { session_id: shown } = await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: at("/") });
    check("opening a window cannot release a held request", (await question())?.question.includes("/held") && !orders.length && running().join() === "NB Browser");
    await answers("Don't allow");
    const said = await waits;
    check("the refused request never goes out", !/"sent"/.test(said.text) && !(await poll(() => orders.length, 2000)), [said.text, orders]);
    await sandbox.api("POST", `/api/browser/sessions/${shown}/window-done`);
    await close(page);
    const supervised = await open("/");
    check("new supervised pages stay signed in with NB Browser", supervised.browser === "NB Browser" && signedIn(supervised) && running().join() === "NB Browser", says(supervised));
    await close(supervised);
    await works("full_bypass");

    const full = { profile_id: await account("Full disk") }, only = await open("/in", full);
    const kept = await act(only, "navigate", { url: at("/film") });
    const video = await act(only, "save_pdf"), stays = await look(only);
    check("the answer says so at once", /NB Browser, although .*, because NB Browser has data that it could not save/.test(kept.text), kept.text);
    check("an account stays where it is while NB Browser has something that it could not save", only.browser === "NB Browser" && /^NB Browser, although .*, because NB Browser has data that it could not save/.test(stays.browser) && video.failed && /could not save/.test(video.text) && running().join() === "NB Browser", [says(stays), video.text]);
    await close(only);

    const old = await open("/in", { profile_id: await account("Old engine") });
    check("an engine that doesn't say it keeps held requests shows no page", /^Chrome, because .*before the person said yes/.test(old.browser) && signedIn(old), says(old));
    await close(old);
    appendFileSync(program, "// another version\n");
    const changed = await open("/in", { profile_id: await account("Changed engine") });
    check("nor does one that says so, but that nobody checked", /^Chrome, because .*have not passed with this version yet/.test(changed.browser) && signedIn(changed), says(changed));
    await close(changed);
  } finally {
    rmSync(dirname(program), { recursive: true, force: true });
    agent.close();
    site.close();
  }
}
