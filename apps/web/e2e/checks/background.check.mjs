// An agent that leaves a build running has answered: its reply stands, messages reach it, and it goes on by itself.
// While it works, Stop and what can be done with a waiting message are always in sight.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { connect } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

process.env.NB_BROWSER_HEADLESS = "1";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const [bin, starts] = [join(home, ".local/bin"), join(home, "claude-starts")];
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude"), `#!/bin/bash\nCLAUDE_STARTS="${starts}" exec "${process.execPath}" "${join(import.meta.dirname, "../mock-claude.mjs")}" "$@"\n`, { mode: 0o755 });
  await api("POST", "/api/settings/providers", { id: "nova", display_name: "Claude", driver: "claude_cli", enabled: true, binary_path: join(bin, "claude"), default_model: "claude-nova-9", allowed_models: ["claude-nova-9"] });
  const made = await api("POST", "/api/projects", { title: "Shop", workspace_root: projects[0].dir, autonomy_policy: "propose", default_provider: "nova", default_model: "claude-nova-9" });
  const project = made.project ?? made;
  const start = async (title) => { const made = await api("POST", `/api/projects/${project.id}/threads`, { title, provider_id: "nova", model: "claude-nova-9" }); return made.thread ?? made; };
  const thread = await start("Build"), other = await start("Other");
  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const send = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.click("[data-send-button]"); };
  const shows = (text, ms = 15_000) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, ms);
  const stop = "document.querySelector('[data-stop-turn-btn]')", still = "document.querySelector('[data-background-work]')";
  const row = `document.querySelector('[data-thread-id="${thread.id}"]')`;
  const said = async () => (await api("GET", `/api/threads/${thread.id}/state`)).timeline.filter((m) => m.role !== "reasoning").map((m) => `${m.role}: ${m.content}`);
  const seen = (item) => `(() => { const e = ${item}; if (!e) return false; for (let up = e; up; up = up.parentElement) if (Number(getComputedStyle(up).opacity) < 0.5) return false; return e.getBoundingClientRect().width > 0; })()`;
  const file = (name) => join(home, name);

  await send(`Please build it [[build ${file("one")}]]`);
  check("the reply stands while the build still runs", await shows("I started the build.") && await page.until(`!${stop}`, 15_000));
  check("the page names what still runs", await page.until(`${still}?.innerText.includes("Build one")`, 10_000));
  check("and so does the list of threads", await page.until(`${row}?.innerText.includes("Waiting for Build one")`, 10_000), await page.ev(`${row}?.innerText`));
  await send("How is it going?");
  check("a message reaches it meanwhile", await shows("I heard: How is it going?"));
  await page.until(`!${stop}`, 15_000);
  check("in the same process, so the build goes on", readFileSync(starts, "utf8").trim().split("\n").length === 1 && !!(await page.until(`${still}?.innerText.includes("Build one")`, 10_000)));

  writeFileSync(file("one.next"), "");
  writeFileSync(file("one"), "");
  check("it goes on by itself when that ends", await shows("The first half is built.") && await shows("Finished in the background: Build one"));
  check("and what runs next is named", await page.until(`!${stop} && ${still}?.innerText.includes("Build one.2")`, 15_000));
  await page.goto(`/?project=${project.id}&thread=${other.id}`);
  writeFileSync(file("one.2"), "");
  check("elsewhere, only the end of all of it is announced", await page.until(`${row}?.innerText.includes("Reply ready")`, 15_000), await page.ev(`${row}?.innerText`));
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  check("and nothing is left running", await shows("The build is done") && await page.until(`!${still}`, 10_000));
  const lines = await said();
  check("the conversation has each answer once, in order", lines.length === 8 && ["user: Please", "assistant: I started", "user: How is", "assistant: I heard", "user: Finished in", "assistant: The first half", "user: Finished in", "assistant: The build is done"].every((text, i) => lines[i].startsWith(text)), lines);

  await send(`Again [[build ${file("two")}]]`);
  await page.until(`!${stop} && ${still}`, 15_000);
  await page.click("[data-stop-background]");
  check("what still runs can be stopped", await page.until(`!${still}`, 10_000));
  writeFileSync(file("two"), "");

  await send(`Work [[hold ${file("three")}]]`);
  await page.until(stop, 10_000);
  await page.click(".nb-composer-input");
  await page.type("Make it blue");
  check("Send takes the place of Stop while something is written", await page.until(`!${stop} && document.querySelector('[data-send-button]')`, 3_000));
  // A button that has just changed ignores a click for a moment.
  const sendIt = async () => { await new Promise((done) => setTimeout(done, 400)); await page.click("[data-send-button]"); };
  await sendIt();
  const unread = "document.querySelector('[data-unread-edit]')";
  check("a message it has not read can be edited, without hovering over it", await page.until(seen(unread), 10_000));
  await page.ev(`${unread}.click()`);
  check("that puts it back in the message box", await page.until(`document.querySelector('.nb-composer-input').value === "Make it blue" && !document.querySelector('[data-unread]')`, 10_000));
  await sendIt();
  await page.until("document.querySelector('[data-unread-remove]')", 10_000);
  await page.ev("document.querySelector('[data-unread-remove]').click()");
  check("or be removed", await page.until("!document.querySelector('[data-unread]')", 10_000));
  await api("POST", `/api/projects/${project.id}/thoughts`, { thread_id: thread.id, content: "Then the footer" });
  await page.until("document.querySelector('[data-queued-item]')", 10_000);
  check("so can one that is queued", await page.until(`${seen("document.querySelector('[data-queued-edit]')")} && ${seen("document.querySelector('[data-queued-remove]')")}`, 5000));
  await page.ev("document.querySelector('[data-queued-remove]').click()");
  const side = `document.querySelector('[data-sidebar-stop-thread="${thread.id}"]')`;
  const at = await page.ev(`JSON.stringify(${side}?.getBoundingClientRect().toJSON())`);
  const { x, y } = JSON.parse(at);
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x + 4, y: y + 4 });
  await page.until(`${row}.querySelector('[data-thread-menu-btn]')?.getBoundingClientRect().width > 0`, 3000);
  check("the Stop of a thread stays put when its other buttons come out", await page.ev(`JSON.stringify(${side}?.getBoundingClientRect().toJSON())`) === at && !!at);
  writeFileSync(file("three"), "");
  await page.until(`!${stop}`, 15_000);
  check("what was taken back never reached it", !(await said()).some((line) => /Make it blue|Then the footer/.test(line)), await said());
  // From another chat: an answer calls who asked, and what the agent reports after that calls nobody until its work is done.
  await page.goto(`/?project=${project.id}&thread=${other.id}`);
  const count = (id) => `Number(document.querySelector('[data-triage-filter="${id}"]')?.innerText.match(/\\d+/)?.[0] ?? 0)`;
  const counts = () => page.ev(`[${count("needs_me")}, ${count("running")}].join()`);
  await page.until(`${row} && ${count("needs_me")} === 0`, 10_000);
  await api("POST", `/api/threads/${thread.id}/send`, { content: `Once more [[build ${file("four")}]]` });
  check("an answer calls who asked, also while the build runs", await page.until(`${row}?.innerText.includes("Reply ready") && ${count("needs_me")} === 1 && ${count("running")} === 1`, 15_000), await counts());
  writeFileSync(file("four.next"), "");
  writeFileSync(file("four"), "");
  check("what it reports after that only says what it waits for", await page.until(`${row}?.dataset.threadStatus === "update" && ${row}.innerText.includes("Waiting for Build four.2")`, 15_000), await page.ev(`${row}?.innerText`));
  check("it needs nobody and counts as running", await page.until(`${count("needs_me")} === 0 && ${count("running")} === 1`, 5_000), await counts());
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "check-in.jpg"));
  await page.ev(`document.querySelector('[data-triage-filter="running"]').click()`);
  check("it is in the list of running ones", await page.until(row, 5_000));
  await page.ev(`document.querySelector('[data-triage-filter="needs_me"]').click()`);
  check("and not among those that need you", await page.until(`!${row}`, 5_000));
  writeFileSync(file("four.2"), "");
  check("until the build is done and there is something to read", await page.until(`${row}?.innerText.includes("Reply ready") && ${count("needs_me")} === 1`, 15_000), await page.ev(`${row}?.innerText`));
  await page.ev(`document.querySelector('[data-triage-filter="all"]').click()`);

  // A page that waits for a sign-in needs the person, however much goes on besides.
  const site = createServer((_, answer) => answer.setHeader("content-type", "text/html").end('<!doctype html><title>Shop</title><form><input name="email" type="email"><input name="password" type="password"><button>Sign in</button></form>'));
  await new Promise((done) => site.listen(sandbox.port + 15, "127.0.0.1", done));
  const agent = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: base, NB_CODE_HOME: home, HOME: home, NB_CODE_THREAD_ID: thread.id });
  const opened = await agent.call("computer_open", { url: `http://localhost:${sandbox.port + 15}/` });
  await api("POST", `/api/threads/${thread.id}/send`, { content: `And again [[build ${file("five")}]]` });
  await page.until(`${count("running")} === 1`, 15_000);
  writeFileSync(file("five.next"), "");
  writeFileSync(file("five"), "");
  await page.until(`document.querySelector('[data-thread-id="${thread.id}"]')?.dataset.threadStatus === "done"`, 15_000);
  const half = async () => (await said()).at(-1) === "assistant: The first half is built. The second runs now.";
  for (let i = 0; i < 100 && !await half(); i++) await new Promise((done) => setTimeout(done, 100));
  check("a chat whose page waits for a sign-in needs you while its build runs", !opened.failed && await half() && await page.until(`${row}?.dataset.threadStatus === "done" && ${count("needs_me")} === 1 && ${count("running")} === 1`, 15_000), await page.ev(`${row}?.innerText`));
  writeFileSync(file("five.2"), "");
  await page.until(`${count("running")} === 0`, 15_000);
  agent.close();
  site.close();
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
