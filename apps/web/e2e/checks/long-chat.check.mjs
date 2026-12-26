// A conversation that gets long: how full it is counts to where the agent sums up, the person sees when it does that, and
// the work goes on by itself.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  writeFileSync(join(bin, "claude"), `#!/bin/bash\nexec "${process.execPath}" "${join(import.meta.dirname, "../mock-claude.mjs")}" "$@"\n`, { mode: 0o755 });
  await api("POST", "/api/settings/providers", { id: "nova", display_name: "Claude", driver: "claude_cli", enabled: true, binary_path: join(bin, "claude"), default_model: "claude-opus-5-6", allowed_models: ["claude-opus-5-6"] });
  const made = await api("POST", "/api/projects", { title: "Shop", workspace_root: projects[0].dir, default_provider: "nova", default_model: "claude-opus-5-6" });
  const project = made.project ?? made;
  const start = async (title) => { const made = await api("POST", `/api/projects/${project.id}/threads`, { title, provider_id: "nova", model: "claude-opus-5-6" }); return made.thread ?? made; };
  const page = await chrome.page(base);
  const open = (thread) => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const send = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.click("[data-send-button]"); };
  const shows = (text, ms = 15_000) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, ms);
  const fullness = (pct) => page.until(`document.querySelector('[data-context-bar]')?.dataset.contextPct === "${pct}"`, 15_000);
  const meter = () => page.ev("document.querySelector('[data-context-bar]')?.getAttribute('aria-label')");
  const shot = (name) => process.env.E2E_SHOTS && page.shot(`${process.env.E2E_SHOTS}/long-chat-${name}.jpg`);
  const stop = "document.querySelector('[data-stop-turn-btn]')";
  const file = (name) => join(home, name);

  const long = await start("Move the shop");
  await open(long);
  await send(`Move all of it [[full ${file("room")}]]`);
  check("the meter counts to where Claude sums up, not to the whole window", await fullness(98), await meter());
  writeFileSync(file("room.start"), "");
  check("the chat says that it sums up", await page.until(`document.querySelector('[data-work-activity-rail], [data-timeline-scroll]')?.innerText.includes("Summing up older messages")`, 15_000));
  check("and so does the top", await page.until(`document.querySelector('[data-header-live-working]')?.innerText.includes("Summing up older messages")`));
  check("and the list of threads", await page.until(`document.querySelector('[data-thread-id="${long.id}"]')?.innerText.includes("Summing up older messages")`), await page.ev(`document.querySelector('[data-thread-id="${long.id}"]')?.innerText`));
  await shot("sums-up");
  writeFileSync(file("room"), "");
  check("then it goes on with its work", await shows("I heard: Move all of it") && await page.until(`!${stop}`, 15_000));
  check("and the meter shows the room it made", await fullness(6), await meter());
  await page.click("[data-context-bar]");
  await page.until("document.querySelector('[data-context-popover]')");
  await page.settled();
  const about = await page.ev("document.querySelector('[data-context-popover]').innerText.replace(/\\s+/g, ' ')");
  check(
    "its window says when that happens and how to get more room",
    about.includes("NB Code compacts at 80% after a reply.")
      && about.includes("At 367K tokens, the agent sums up older messages by itself and goes on.")
      && about.includes("The model has room for 1M"),
    about,
  );
  await shot("window");
  await page.click("[data-popover-compact]");
  check("asked to, Claude shortens its own session", await page.until("!document.querySelector('[data-popover-compact]:disabled')", 15_000) && await fullness(6), await meter());
  await page.key("Escape");

  // A session that is too long to read.
  const stuck = await start("Count the stock");
  await open(stuck);
  await send("Count all of it [[too long]]");
  check("work that found no room goes on by itself", await shows("Older messages are summed up to make room.", 20_000) && await shows("I heard:", 20_000), await page.ev("document.querySelector('[data-timeline-scroll]')?.innerText.slice(-600)"));
  await page.until(`!${stop}`, 15_000);
  const { timeline } = await api("GET", `/api/threads/${stuck.id}/state`);
  check("once, with the session it had", timeline.filter((item) => item.metadata_json.includes("room_resume")).length === 1 && timeline.every((item) => item.role !== "summary"), timeline.map((item) => `${item.role}: ${item.content.slice(0, 80)}`));
  check("and the chat shows one line about it, no failure", await page.ev("!document.querySelector('[data-turn-failure]') && !document.querySelector('[data-timeline-scroll]').innerText.includes('too long for the model')"));
  await shot("went-on");

  // Summing up takes minutes, so the person sees it and can stop it.
  writeFileSync(file("slow-compact"), "");
  const slow = await start("Sort the shelves");
  await open(slow);
  await send("Sort all of it [[too long]]");
  const between = "document.querySelector('[data-between-replies]')";
  check("a chat that sums up between two replies says so", await page.until(`${between}?.innerText.includes("Summing up older messages")`, 20_000));
  check("and has a Stop button", await page.until(`Boolean(${stop})`));
  await shot("between");
  await new Promise((done) => setTimeout(done, 500));
  await page.click("[data-stop-turn-btn]");
  check("Stop ends it", await shows("You stopped it.") && await page.until(`!${stop} && !${between}`, 10_000));
  writeFileSync(file("compact-now"), "");
  await new Promise((done) => setTimeout(done, 1_500));
  check("and nothing goes on after that", await page.ev(`!${stop} && !document.querySelector('[data-timeline-scroll]').innerText.includes('I heard')`));

  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
