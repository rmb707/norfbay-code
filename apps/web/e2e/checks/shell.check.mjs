import { existsSync, writeFileSync } from "node:fs";

// Keys, dialogs, labels, history, drafts and errors in one place, on a desktop and on a phone.
const TITLE = "document.querySelector('[data-header-thread-title]')?.innerText.trim()";
const BOX = "document.querySelector('.nb-composer-input')";
const SCROLL = "document.querySelector('[data-timeline-scroll]')";
const ZOOM = "document.documentElement.style.zoom";

export default async function ({ sandbox, chrome, check }) {
  const { threads, project } = sandbox.projects[0];
  const [one, two] = threads;
  const page = await chrome.page(sandbox.base);
  const link = (thread) => `/?project=${project.id}&thread=${thread.id}`;
  const pick = async (thread) => {
    await page.ev(`window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: ${JSON.stringify(thread.id)} } }))`);
    await page.until(`${TITLE} === ${JSON.stringify(thread.title)}`);
  };
  const press = (key, code, mods) => page.ev(`!window.dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, code: "${code}", bubbles: true, cancelable: true, ctrlKey: true, ...${JSON.stringify(mods ?? {})} }))`);

  // Browser history and the keys for it.
  await page.goto(link(one));
  await pick(two);
  await page.ev("history.back()");
  check("Back returns to the last thread", await page.until(`${TITLE} === ${JSON.stringify(one.title)}`));
  await press("]", "BracketRight");
  check("the forward key goes on again", await page.until(`${TITLE} === ${JSON.stringify(two.title)}`));
  await press("{", "BracketLeft", { shiftKey: true });
  check("the key for the thread above works", await page.until(`${TITLE} !== ${JSON.stringify(two.title)}`));

  // Zoom.
  for (let i = 0; i < 3; i++) await press("=", "Equal");
  check("zooming in three times adds up", await page.until(`${ZOOM} === "1.3"`), await page.ev(ZOOM));
  await page.settled();
  const middle = (selector) => page.ev(`(() => { const b = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
  const [x, y] = await middle("[data-header-thread-title]");
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  await page.until("document.querySelector('[data-nb-tooltip]')");
  const off = Math.round(Math.abs((await middle("[data-nb-tooltip]"))[0] - (await middle("[data-header-thread-title]"))[0]));
  check("a label sits at its button while zoomed", off < 40, `${off} px away`);
  await press("0", "Digit0");
  await page.until(`${ZOOM} === "1"`);

  await page.settled();
  const side = "[aria-label='Toggle side panel']";
  const [sideX, sideY] = await middle(side);
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: sideX, y: sideY });
  await page.until("document.querySelector('[data-nb-tooltip]')?.innerText.includes('terminal')");
  const keys = await page.ev("document.querySelector('[data-nb-tooltip]')?.innerText");
  check("keys are named as they are printed here", /terminal/.test(keys) && /⌘/.test(keys) === (process.platform === "darwin"), keys);

  // The menu of the title.
  await pick(one);
  await page.until(`${TITLE} === ${JSON.stringify(one.title)}`);
  // Once a thread is open, its message box takes the keyboard.
  await page.settled();
  check("the header's right side has only the side panel button", (await page.ev("[...document.querySelector('header').lastElementChild.querySelectorAll('button')].map((b) => b.ariaLabel).join()")) === "Toggle side panel");
  const items = "[...document.querySelectorAll('[data-title-menu-list] [role=menuitem]')]";
  const menu = async () => { await page.ev("document.querySelector('[data-title-menu]').focus()"); await page.key("Enter"); return page.until(`${items}.length`); };
  check("the title opens its menu from the keyboard", await menu());
  const rows = await page.ev(`${items}.map((e) => e.innerText.replace(/\\s+/g, " "))`);
  check("which has every action with its key", ["Rename F2", "Settle", "Checkpoints", "Dev servers", "Split view", "Find in this thread", "Search all threads"].every((name) => rows.some((row) => row.startsWith(name))) && rows.filter((row) => /⌘|Ctrl|F2/.test(row)).length === 5, rows);
  await page.key("Escape");
  check("Escape closes it and returns to the title", await page.until(`!${items}.length && document.activeElement.matches("[data-title-menu]")`));
  await menu();
  await page.key("ArrowDown");
  await page.key("Enter");
  check("the arrow keys and Enter settle the thread", await page.until("document.querySelector('[data-hud-toast]')?.innerText.includes('Thread settled')"));
  check("and the focus is back at the title", await page.ev("document.activeElement.matches('[data-title-menu]')"));
  await menu();
  await page.click("[data-header-settle-btn][data-settled=true]");
  check("and the same row reopens it", await page.until("document.querySelector('[data-hud-toast]')?.innerText.includes('Thread reopened')"));
  await menu();
  await page.key("Enter");
  await page.until("document.activeElement.matches('[data-header-rename-input]')");
  one.title = "A better name";
  await page.type(one.title);
  await page.key("Enter");
  check("Rename edits the title in place", await page.until(`${TITLE} === ${JSON.stringify(one.title)}`));
  await menu();
  await page.click("[data-dev-server-pill]");
  check("a list takes the menu's place and the focus", await page.until("document.querySelector('[data-dev-server-popover]')?.contains(document.activeElement)"));
  await page.key("Escape");
  await menu();
  await page.click("[data-header-find]");
  check("Find opens the search of this thread", await page.until("document.querySelector('[data-thread-find-bar]')"));
  await page.key("Escape");
  await menu();
  await page.click("[data-global-search-trigger]");
  check("and the last row searches all of them", await page.until("document.querySelector('[role=dialog][aria-modal=true] input')"));
  await page.key("Escape");
  await page.until("!document.querySelector('[role=dialog]')");

  // Escape and Tab belong to the top dialog.
  await press(",", "Comma");
  await page.until("document.querySelector('[role=dialog]')");
  const dialogs = "document.querySelectorAll('[aria-modal=true]').length";
  await press("k", "KeyK");
  await page.until(`${dialogs} === 2`);
  await page.key("Tab");
  check("Tab stays in the dialog on top", await page.ev("[...document.querySelectorAll('[aria-modal=true]')].at(-1).contains(document.activeElement)"));
  await page.key("Escape");
  check("Escape closes only the top dialog", await page.until(`${dialogs} === 1`));
  await page.key("Escape");
  await page.until(`${dialogs} === 0`);

  // Drafts.
  await pick(one);
  await page.click(".nb-composer-input");
  await page.type("Half a thought");
  await page.ev(`(() => { const data = new DataTransfer(); data.setData("text/plain", "pasted line\\n".repeat(60)); ${BOX}.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true })); })()`);
  await page.until("document.querySelector('[data-pasted-snippet-chip]')");
  await pick(two);
  check("a draft stays with its thread", (await page.ev(`${BOX}.value`)) === "" && !(await page.ev("!!document.querySelector('[data-pasted-snippet-chip]')")));
  await pick(one);
  check("and is there on return", await page.until(`${BOX}.value === "Half a thought"`));
  check("with the text that was pasted", await page.until("document.querySelector('[data-pasted-snippet-chip]')"));
  await page.goto(link(one));
  check("also after a reload", await page.until(`${BOX}.value === "Half a thought" && document.querySelector('[data-pasted-snippet-chip]')`));

  // The place in a long thread.
  await page.ev(`(() => { const s = ${SCROLL}; s.dispatchEvent(new WheelEvent("wheel", { bubbles: true })); s.scrollTop = s.scrollHeight / 3; })()`);
  const readFrom = `[...${SCROLL}.querySelectorAll("[data-timeline-item-id]")].find((e) => e.getBoundingClientRect().bottom > ${SCROLL}.getBoundingClientRect().top + 60)?.dataset.timelineItemId`;
  await page.settled();
  const reading = await page.ev(readFrom);
  await pick(two);
  await pick(one);
  check("a thread opens where it was left", await page.until(`${readFrom} === ${JSON.stringify(reading)}`, 2000));

  // One broken message.
  await page.ev(`(() => { const real = window.fetch; window.fetch = async (url, init) => { const res = await real(url, init); if (!/${two.id}.state/.test(url)) return res; const body = await res.json(); body.timeline[3].metadata_json = "null"; return new Response(JSON.stringify(body), { status: 200 }); }; })()`);
  await page.ev(`localStorage.clear()`);
  const errorsBefore = page.errors.length;
  await page.until("false", 100);
  await pick(two);
  check("a message with broken data does not take the app down", await page.until(`${BOX} && ${SCROLL}.innerText.includes("I changed the header")`));
  page.errors.splice(errorsBefore);

  // The same number of changed files everywhere.
  await page.goto(link(threads.at(-1)));
  const counts = await page.ev(`[...document.body.innerText.matchAll(/(\\d+) (?:files?|changed|uncommitted)|Review diff \\((\\d+)\\)/g)].map((m) => m[1] ?? m[2])`);
  check("every count of changed files agrees", counts.length > 1 && new Set(counts).size === 1, counts);

  // Work in a thread's own copy of the project.
  const { thread: apart } = await sandbox.api("POST", `/api/projects/${project.id}/threads`, { title: "Works apart", workspace_mode: "worktree" });
  const work = `${apart.worktree_path}/work.txt`;
  writeFileSync(work, "hours of work\n");
  await page.goto(link(apart));
  await page.until("document.querySelector('[data-workspace-mode-option=local]')");
  await page.click("[data-workspace-mode-option=local]");
  await page.until("document.querySelector('[data-hud-toast]')");
  check("switching a thread to the project folder never deletes its work", existsSync(work), await page.ev("document.querySelector('[data-hud-toast]')?.innerText"));

  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
  await page.close();

  // A phone.
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(link(one));
  const width = "document.querySelector('[data-header-thread-title]').getBoundingClientRect().width";
  const idle = await phone.ev(width);
  await phone.emit(one.id, { type: "meta", started: true, provider_id: "mock", model: "mock-1" }, project.id);
  await phone.emit(one.id, { type: "tool_call", id: "a", name: "run_a_command_with_a_long_name", arguments: "{}" }, project.id);
  await phone.until("document.querySelector('[data-header-live-working]')");
  const state = await phone.ev("(() => { const e = document.querySelector('[data-header-live-working]'); return [e.getBoundingClientRect().width, e.textContent]; })()");
  check("a running turn is a dot beside the title", state[0] <= 20 && state[1].startsWith("Running"), state);
  check("and leaves the title its room", (await phone.ev(width)) >= idle - 24, [idle, await phone.ev(width)]);
  // A thread without messages also offers the switch between project folder and worktree.
  for (const [thread, size] of [[one, 320], [one, 390], [one, 844], [threads.at(-1), 320], [threads.at(-1), 390]]) {
    await phone.ev(`window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: ${JSON.stringify(thread.id)} } }))`);
    await phone.until(thread === one ? `${SCROLL}.innerText.includes("I changed the header")` : "document.querySelector('[data-workspace-mode-option=local]')");
    await phone.send("Emulation.setDeviceMetricsOverride", { width: size, height: size === 844 ? 390 : 700, deviceScaleFactor: 2, mobile: true });
    await phone.settled();
    const wide = await phone.ev("document.documentElement.scrollWidth - innerWidth");
    const where = `${size} px${thread === one ? "" : " in a new thread"}`;
    check(`nothing is wider than the page at ${where}`, wide <= 0, wide);
    const cut = await phone.ev(`(() => { const box = document.querySelector(".nb-composer-shell"); const edge = box.getBoundingClientRect(); return [...box.querySelectorAll("button")].filter((b) => b.checkVisibility() && (b.getBoundingClientRect().right > edge.right || b.getBoundingClientRect().left < edge.left)).map((b) => b.ariaLabel ?? b.innerText); })()`);
    check(`every button of the message box fits at ${where}`, cut.length === 0, cut);
  }
  // One agent waits for a sign-in and one for a key.
  await phone.send("Emulation.setDeviceMetricsOverride", { width: 320, height: 640, deviceScaleFactor: 2, mobile: true });
  await phone.ev(`(() => { const real = window.fetch; window.fetch = async (url, init) => { const res = await real(url, init); if (!/api.status/.test(url)) return res; const body = await res.json(); body.browser_checkpoints = [{ session_id: "s", url: "https://accounts.example.com", title: "", gate: { domain: "accounts.example.com", sign_ins: [] } }]; body.pending_secret_prompts = [{ id: "k", service: "stripe", account: "", label: "Stripe secret key", reason: "" }]; return new Response(JSON.stringify(body)); }; document.dispatchEvent(new Event("visibilitychange")); })()`);
  await phone.until("document.querySelector('[data-topbar-sign-in-pill]') && document.querySelector('[data-topbar-secret-pill]')", 15_000);
  const crowd = await phone.ev("(() => { const boxes = [...document.querySelectorAll('header button')].filter((b) => b.checkVisibility()).map((b) => b.getBoundingClientRect()); return [boxes.length, boxes.every((b, i) => b.right <= innerWidth && (i === 0 || b.left >= boxes[i - 1].right - 1))]; })()");
  check("what needs the owner fits beside the title on a small phone", crowd[0] === 5 && crowd[1], crowd);
  // Still on its side, now with the on-screen keyboard.
  await phone.goto(link(threads[2]));
  await phone.send("Emulation.setDeviceMetricsOverride", { width: 844, height: 190, deviceScaleFactor: 2, mobile: true });
  const room = "(() => { const at = (s) => document.querySelector(s).getBoundingClientRect(); return [at('header').bottom, at('.nb-composer-shell').top, at('.nb-composer-shell').bottom, innerHeight]; })()";
  check("the message box fits above the keyboard of a phone on its side", await phone.until(`(([head, top, bottom, page]) => head < top && bottom <= page)(${room})`), await phone.ev(room));
}
