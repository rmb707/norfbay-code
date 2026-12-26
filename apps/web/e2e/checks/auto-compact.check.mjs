// Automatic compaction setting (Settings + Context popover) and "Compact now" during a reply.
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  writeFileSync(
    join(bin, "claude"),
    `#!/bin/bash\nexec "${process.execPath}" "${join(import.meta.dirname, "../mock-claude.mjs")}" "$@"\n`,
    { mode: 0o755 },
  );
  await api("POST", "/api/settings/providers", {
    id: "nova",
    display_name: "Claude",
    driver: "claude_cli",
    enabled: true,
    binary_path: join(bin, "claude"),
    default_model: "claude-opus-5-6",
    allowed_models: ["claude-opus-5-6"],
  });
  const made = await api("POST", "/api/projects", {
    title: "Shop",
    workspace_root: projects[0].dir,
    default_provider: "nova",
    default_model: "claude-opus-5-6",
  });
  const project = made.project ?? made;
  const created = await api("POST", `/api/projects/${project.id}/threads`, {
    title: "Auto compact",
    provider_id: "nova",
    model: "claude-opus-5-6",
  });
  const thread = created.thread ?? created;
  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);

  const send = async (text) => {
    await page.click(".nb-composer-input");
    await page.type(text);
    await page.click("[data-send-button]");
  };
  const shows = (text, ms = 15_000) =>
    page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, ms);
  const stop = "document.querySelector('[data-stop-turn-btn]')";
  const file = (name) => join(home, name);

  // Give the thread a measured context so the Context popover shows "Compact now".
  await send("Hello there");
  check("first reply finishes", await shows("I heard: Hello there") && await page.until(`!${stop}`, 15_000));

  // Open Context popover: switch "Compact automatically" is present and on by default.
  await page.click("[data-context-bar]");
  await page.until("document.querySelector('[data-context-popover]')");
  const sw = "document.querySelector('[data-popover-auto-compact]')";
  check("Context popover has the Compact automatically switch", await page.until(`Boolean(${sw})`, 5_000));
  check("switch starts on", await page.ev(`${sw}?.getAttribute('aria-checked')`) === "true");

  // Turn it off from the popover and check the truthful text + persisted setting.
  await page.click("[data-popover-auto-compact]");
  check(
    "turning it off updates the switch and popover text",
    await page.until(
      `${sw}?.getAttribute('aria-checked') === "false" && document.querySelector('[data-context-popover]')?.innerText.includes("Automatic compaction is off")`,
      5_000,
    ),
    await page.ev("document.querySelector('[data-context-popover]')?.innerText"),
  );
  const afterOff = await api("GET", "/api/settings");
  check("setting persisted as off", afterOff.harness?.auto_compact === false, afterOff.harness);

  // Turn it back on.
  await page.click("[data-popover-auto-compact]");
  check("turning it back on works", await page.until(`${sw}?.getAttribute('aria-checked') === "true"`, 5_000));
  await page.key("Escape");

  // Settings -> Behavior -> Chats has "Compact automatically" and threshold selector.
  await page.click('[aria-label="Settings"]');
  await page.until(`[...document.querySelectorAll('[role="dialog"] button')].some((b) => b.innerText.trim() === "Behavior")`, 10_000);
  await page.ev(`[...document.querySelectorAll('[role="dialog"] button')].find((b) => b.innerText.trim() === "Behavior")?.click()`);
  const thresholdSel = `document.querySelector('[aria-label="Compact automatically at"]')`;
  check("Settings Behavior shows Compact automatically threshold", await page.until(`Boolean(${thresholdSel})`, 5_000));
  await page.ev(`(() => { const s = ${thresholdSel}; Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(s, "70"); s.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  let savedPct = null;
  for (let i = 0; i < 40; i++) {
    savedPct = (await api("GET", "/api/settings")).harness?.auto_compact_percent;
    if (savedPct === 70) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  check("threshold persists at 70%", savedPct === 70, savedPct);
  await page.key("Escape");

  // "Compact now" during a running reply: remembered, shown, cancellable, and runs when the reply ends.
  await send(`Hold on [[hold ${file("reply-hold")}]]`);
  await page.until(stop, 10_000);

  await page.click("[data-context-bar]");
  await page.until("document.querySelector('[data-popover-compact]')");
  await page.click("[data-popover-compact]");
  check(
    "Compact now during a reply shows Compacts when this reply ends",
    await page.until(
      `document.querySelector('[data-context-popover]')?.innerText.includes("Compacts when this reply ends")`,
      5_000,
    ),
    await page.ev("document.querySelector('[data-context-popover]')?.innerText"),
  );

  // Take it back.
  await page.click("[data-popover-compact-cancel]");
  check(
    "taking it back restores Compact now",
    await page.until(`Boolean(document.querySelector('[data-popover-compact]'))`, 5_000),
  );

  // Queue it again, then release the reply so compaction runs at the end.
  await page.click("[data-popover-compact]");
  await page.until(`document.querySelector('[data-context-popover]')?.innerText.includes("Compacts when this reply ends")`, 5_000);
  await page.key("Escape");

  writeFileSync(file("reply-hold"), "");
  check("reply finishes", await shows("I heard: Hold on"));
  let finalState = null;
  for (let i = 0; i < 100; i++) {
    finalState = await api("GET", `/api/threads/${thread.id}/state`);
    if (!finalState.compact_pending && !finalState.goes_on && !finalState.active_run) break;
    await new Promise((r) => setTimeout(r, 100));
  }
  check("compact_pending cleared after running", finalState?.compact_pending === false && !finalState?.goes_on, finalState?.compact_pending);

  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
