// Codex as a partner: it asks, listens while it works, stops when told, plans, remembers what it should, and shortens its
// memory.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

const OLD = `
case "$1" in
  --version) echo "codex-cli 0.46.0";;
  login) echo "Logged in using ChatGPT";;
  debug) echo '{"models":[{"slug":"gpt-nova-9","display_name":"GPT Nova 9","context_window":500000,"supported_reasoning_levels":[{"effort":"low"}]}]}';;
  exec) cat > /dev/null; echo '{"type":"thread.started","thread_id":"old1"}'; echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Done the old way."}}'; echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":2}}';;
  *) echo "unrecognized subcommand" >&2; exit 2;;
esac`;

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  const install = async (script) => {
    writeFileSync(join(bin, "codex"), `#!/bin/bash\n${script}\n`, { mode: 0o755 });
    // Saving a provider makes NB Code look for the installed CLIs again.
    await api("POST", "/api/settings/providers", { id: "mock", display_name: "Mock model", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "mock-1", allowed_models: ["mock-1"] });
  };
  await install(`CODEX_STATE="${join(home, "codex-sessions.json")}" exec "${process.execPath}" "${join(import.meta.dirname, "../mock-codex.mjs")}" "$@"`);
  const made = await api("POST", "/api/projects", { title: "Shop", workspace_root: projects[0].dir, autonomy_policy: "propose", default_provider: "codex", default_model: "gpt-nova-9" });
  const project = made.project ?? made;
  const start = async (title) => {
    const thread = await api("POST", `/api/projects/${project.id}/threads`, { title, provider_id: "codex", model: "gpt-nova-9" });
    return thread.thread ?? thread;
  };

  const page = await chrome.page(base);
  const open = (thread, on = page) => on.goto(`/?project=${project.id}&thread=${thread.id}`);
  const send = async (text, on = page) => { await on.click(".nb-composer-input"); await on.type(text); await on.click("[data-send-button]"); };
  const shows = (text, on = page) => on.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, 10_000);
  const idle = (on = page) => on.until("!document.querySelector('[data-stop-turn-btn]')", 10_000);
  const card = "document.querySelector('[data-composer-shell] [data-question]')";
  const asks = (text, on = page) => on.until(`${card}?.innerText.includes(${JSON.stringify(text)})`, 10_000);
  const choose = (words, on = page) => on.ev(`[...document.querySelectorAll("[data-question-option]")].find((b) => b.innerText.includes(${JSON.stringify(words)})).click()`);
  const replies = async (thread) => (await api("GET", `/api/threads/${thread.id}/state`)).timeline.filter((item) => item.role === "assistant");

  const thread = await start("Header");
  await open(thread);
  await send("Look around with [[run git status]]");
  check("a supervised Codex just looks at things", await shows("The command ran."));
  await idle();
  await send("Please [[run npm install left-pad]]");
  check("it asks before it runs a command that changes something", await asks("npm install left-pad"));
  await choose("Allow");
  check("and runs it once that is allowed", await page.until("[...document.querySelectorAll('[data-timeline-scroll] article')].filter((a) => a.innerText.includes('The command ran.')).length === 2", 10_000));
  await idle();
  await send("Now [[edit header.txt]]");
  check("it asks before it changes a file, and names it", await asks("header.txt"));
  check("with the change itself", await page.until("document.querySelector('[data-proposed-change]')?.textContent.includes('+Total with tax')"));
  await choose("Don't allow");
  check("and leaves the file alone when told so", await shows("I left the file alone."));
  await idle();
  await send("One thing is open [[ask]]");
  check("its question opens in the message box, with its answers", await asks("Which colour should the button be?") && (await asks("Green")));
  await choose("Green");
  check("and the answer reaches it", await shows("The button is Green."));
  await idle();

  await send("Change the header [[wait]]");
  await page.until("document.querySelector('[data-stop-turn-btn]')");
  await shows("Change the header");
  await send("and the footer");
  check("a message sent while it works reaches it at once", await shows("Then I'll also do this: and the footer"));
  await idle();
  const last = (await api("GET", `/api/threads/${thread.id}/state`)).timeline.filter((item) => item.role !== "reasoning").slice(-4);
  const steps = JSON.parse(last[1].metadata_json).tools?.map((step) => step.name).join();
  check("without starting over: what it did before stays above the message", last.map((item) => item.role).join() === "user,assistant,user,assistant" && steps === "run_command", last.map((item) => [item.role, item.content]));

  const napping = `4343.${sandbox.port}`;
  const naps = () => execFileSync("ps", ["-A", "-o", "args="], { encoding: "utf8", maxBuffer: 64 << 20 }).split("\n").filter((line) => line.trim() === `sleep ${napping}`).length;
  // Start from the keyboard so Stop is a distinct click, even on a fast runner.
  // steer.check covers the double click on Send that must not stop a turn.
  await page.click(".nb-composer-input");
  await page.type(`fact: maple [[sleep ${napping}]]`);
  await page.key("Enter");
  check("its command is running", await poll(() => naps() === 1, 10_000));
  const says = (place) => page.until(`document.querySelector('${place}')?.innerText.includes('Running a command')`);
  check("the sidebar and the header say so in plain words", (await says(`[data-thread-id="${thread.id}"]`)) && (await says("[data-header-live-working]")));
  await page.click("[data-stop-turn-btn]");
  check("Stop ends the command too", await poll(() => naps() === 0, 8000));
  await idle();

  const about = await start("About page");
  await open(about);
  const pick = async (control, option) => { await page.click(control); await page.click(option); await page.key("Escape"); };
  await pick("[data-effort-control]", "[data-speed-option=priority]");
  await pick("[data-mode-control]", "[data-mode-option=plan]");
  await page.until("document.querySelector('[data-mode-control]').dataset.modeControl === 'plan'");
  await send("Rename the about page");
  check("Codex plans at the chosen speed, and can't change a file", await shows("I looked around with priority speed, plan mode, readOnly."));
  await idle();
  const [plan] = await replies(about);
  check("its plan is the reply", plan.content.trimEnd().endsWith("1. Rename the page\n2. Check the links"), plan.content);
  check("and can be started from the message box", await page.until("document.querySelector('[data-start-building]')"));
  await page.click("[data-start-building]");
  check("then it builds, at the same speed", await shows("I work with priority speed, default mode, workspaceWrite."));
  await idle();
  await pick("[data-effort-control]", "[data-speed-option=usual]");
  await pick("[data-mode-control]", "[data-mode-option=ask]");
  await page.until("!document.querySelector('[data-speed-on]') && document.querySelector('[data-mode-control]').dataset.modeControl === 'ask'");
  await send("What is on it? [[limits]]");
  check("back at the usual speed it only answers", await shows("I work with usual speed, default mode, readOnly."));
  await idle();

  const memory = await start("Memory");
  await open(memory);
  for (const word of ["birch", "cedar"]) {
    await send(`Keep this fact: ${word}`);
    await page.until(`[...document.querySelectorAll('[data-timeline-scroll] article')].filter((a) => a.innerText.includes('Noted.')).length === ${word === "birch" ? 1 : 2}`, 10_000);
    await idle();
  }
  await send("What do you know? [[recall]]");
  check("the next message continues the same session", await shows("I know: birch, cedar."));
  await idle();
  const [first] = await replies(memory);
  const { thread: fork } = await api("POST", `/api/threads/${memory.id}/fork`, { up_to_item_id: first.id });
  await open(fork);
  await send("What do you know here? [[recall]]");
  check("a fork knows what came before it, and nothing after", await shows("I know: birch."));
  await idle();
  await open(memory);
  await send("And you? [[recall]]");
  check("the original keeps everything", await page.until("[...document.querySelectorAll('[data-timeline-scroll] article')].filter((a) => a.innerText.includes('I know: birch, cedar.')).length === 2", 10_000));
  await idle();

  const size = () => page.ev("Number(document.querySelector('[data-context-bar]').dataset.contextPct)");
  const full = await size();
  await send("/compact");
  check("Codex shortens its own memory, and the meter shows it", await page.until(`Number(document.querySelector('[data-context-bar]').dataset.contextPct) < ${full}`, 10_000), full);
  await send("What is left? [[recall]]");
  check("and the thread goes on from the shorter one", await shows("I know: (shortened)."));
  await idle();

  await page.click("[data-composer-more]");
  await page.click("[data-more-item=goal]");
  await send("Make every test pass");
  check("with a goal it goes on by itself until that is reached", await shows("The goal is reached."));
  await idle();
  const [goal] = (await replies(memory)).slice(-1);
  check("as one reply", goal.content.trim() === "Everything is done. The goal is reached.", goal.content);
  const line = "document.querySelector('[data-goal-line]')";
  check("the line above the message box says so too", await page.until(`${line}?.dataset.goalLine === 'met' && ${line}.innerText.includes('2 turns')`), await page.ev(`${line}?.innerText`));

  const goalNow = async () => (await api("GET", `/api/threads/${memory.id}/state`)).goal;
  const turns = () => Object.values(JSON.parse(readFileSync(join(home, "codex-sessions.json"), "utf8"))).flat().length;
  await send("/goal The list is short [[turns 90]]");
  check("each of Codex's turns counts", await page.until(`/Turn [3-9] of 20/.test(${line}?.innerText)`, 15_000), await page.ev(`${line}?.innerText`));
  await page.click("[aria-label='Pause the goal']");
  await idle();
  const { status, note } = await goalNow();
  check("pausing ends it after the turn", status === "paused" && note === "You paused it.", { status, note });
  const before = turns();
  await api("PATCH", `/api/threads/${memory.id}/goal`, { max_turns: 3 });
  await page.click("[aria-label='Resume the goal']");
  check("it ends at the limit of the thread", await poll(async () => (await goalNow()).note === "It reached its limit of 3 turns. Last check: Part 3 is done.", 15_000), await goalNow());
  await idle();
  check("and Codex does nothing more", turns() === before + 3, turns() - before);
  await send("/goal clear");
  check("cleared, it is gone", await page.until(`!${line}`));
  await send("And now? [[limits]]");
  check("the next message is only itself", await shows("I work with usual speed, default mode"));
  await idle();
  check("and starts no goal", (await replies(memory)).at(-1).content.trim() === "I work with usual speed, default mode, workspaceWrite.", (await replies(memory)).at(-1).content);

  check("the limits of the plan come from Codex", await poll(async () => (await api("GET", "/api/status")).cluster.pools.find((pool) => pool.pool === "codex")?.windows.map((window) => `${window.label} ${window.left_percent}`).join() === "5-hour 62,Weekly 79", 10_000));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
  await page.close();

  const phone = await chrome.page(base, "phone");
  await open(await start("On the phone"), phone);
  await send("Please [[run npm install --save-exact @shop/header-components@4.2.0 --registry https://packages.shop.example/npm]]", phone);
  await asks("npm install", phone);
  await phone.settled();
  const outside = await phone.ev(`(() => { const shell = document.querySelector("[data-composer-shell]").getBoundingClientRect(); return [...document.querySelectorAll("[data-question] *")].filter((e) => { const r = e.getBoundingClientRect(); return r.width && (r.left < shell.left - 1 || r.right > shell.right + 1); }).map((e) => e.innerText?.slice(0, 40)); })()`);
  check("phone: a long command fits in the box", outside.length === 0, outside);
  await choose("Allow", phone);
  await idle(phone);
  await phone.close();

  await install(OLD);
  const old = await chrome.page(base);
  const upgrade = await start("Old Codex");
  await open(upgrade, old);
  await send("Hello", old);
  check("a Codex from before this still answers", await shows("Done the old way.", old));
  await idle(old);
  const timeline = (await api("GET", `/api/threads/${upgrade.id}/state`)).timeline;
  check("its first reply says what it can't do", timeline.some((item) => item.role === "reasoning" && item.content.includes("Codex 0.46.0 is older than 0.150")), timeline.map((item) => item.role));
  const known = (await api("GET", "/api/providers")).providers.find((provider) => provider.id === "codex").harness_capabilities;
  check("and so does the choice of supervision", known.permission_detail.includes("can't ask during a reply"), known.permission_detail);
  check("nothing is logged as an error there either", old.errors.length === 0, old.errors.slice(0, 3));
}
