// Keeping many threads in order: snooze, undo, pins, several at once, dragging, files dropped on a row, names,
// threads without a project, and the rules that tidy up.
import { existsSync, writeFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { sleep } from "../browser.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 3, threads: 5, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const [first, second, third] = sandbox.projects;
  const page = await chrome.page(sandbox.base);
  await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  const row = (id) => `[data-thread-id="${id}"]`;
  const q = (selector) => `document.querySelector(${JSON.stringify(selector)})`;
  const there = (selector) => page.until(`!!${q(selector)}`);
  const gone = (selector) => page.until(`!${q(selector)}`);
  const text = (selector) => page.ev(`${q(selector)}?.innerText ?? ""`);
  const says = (selector, words) => page.until(`(${q(selector)}?.innerText ?? "").includes(${JSON.stringify(words)})`);
  /** Where to press it, once it stands still. */
  const at = (selector) => page.ev(`(async () => {
    for (let before, tries = 0; tries < 100; tries++) {
      const el = ${q(selector)};
      el?.scrollIntoView({ block: "nearest" });
      const box = el?.getBoundingClientRect();
      if (box && box.top === before) return { x: box.left + 60, y: box.top + box.height / 2, bottom: box.bottom, top: box.top };
      before = box?.top;
      await new Promise((done) => setTimeout(done, 40));
    }
    throw new Error(${JSON.stringify(`${selector} is not there, or doesn't stand still`)});
  })()`);
  const mouse = (type, { x, y }, more = {}) => page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, ...more });
  const menu = async (selector) => {
    const point = await at(selector);
    await mouse("mousePressed", point, { button: "right" });
    await mouse("mouseReleased", point, { button: "right" });
    if (await there(`[role=menu]${selector.replace("data-thread-id", "data-thread-context-menu")}`)) return;
    // On a busy computer another menu was open once, or none. This says which.
    const shows = await page.ev(`JSON.stringify({ menu: ${q("[role=menu]")}?.dataset.threadContextMenu ?? !!${q("[role=menu]")}, rows: [...document.querySelectorAll("nav [data-thread-id]")].map((el) => [el.dataset.threadId, Math.round(el.getBoundingClientRect().top)]) })`);
    throw new Error(`the menu of ${selector} didn't open after a press at ${Math.round(point.y)}: ${shows}`);
  };
  const nodes = async () => (await sandbox.api("GET", "/api/workspace/tree")).nodes;
  const saved = async (id) => (await nodes()).flatMap((node) => node.threads).find((tn) => tn.thread.id === id)?.thread;
  /** Waits for the server, which hears of a change just after it shows. */
  const kept = async (id, is) => {
    for (const end = Date.now() + 8000; Date.now() < end; ) {
      if (is(await saved(id))) return true;
      await sleep(50);
    }
    return false;
  };
  const shown = (project) => page.ev(`[...${q(`[data-project-id="${project}"]`)}.parentElement.querySelectorAll("[data-thread-id]")].map((el) => el.dataset.threadId)`);
  const undoKey = () => page.key("z", "m");
  const sql = (statement, ...values) => {
    const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
    db.exec("PRAGMA busy_timeout=5000");
    db.prepare(statement).run(...values);
    db.close();
  };

  // Pins that were kept in this browser move to the server, in their order.
  await page.goto("/");
  await page.ev(`localStorage.setItem("nb-code-open-projects", JSON.stringify(${JSON.stringify(Object.fromEntries(sandbox.projects.map((it) => [it.project.id, true])))}))`);
  await page.ev(`localStorage.removeItem("nb-code-pins-handed-over"); localStorage.setItem("nb-code-pinned-threads", JSON.stringify(["${first.threads[2].id}", "${first.threads[0].id}", "deleted-long-ago"]))`);
  await page.goto(`/?project=${first.project.id}&thread=${first.threads[4].id}`);
  await there(`${row(first.threads[2].id)}[data-thread-pinned]`);
  check("pins saved in the browser come along", (await kept(first.threads[2].id, (t) => t.pinned === 1)) && (await kept(first.threads[0].id, (t) => t.pinned === 2)));
  check("pinned threads are first, in their order", (await shown(first.project.id)).slice(0, 2).join() === [first.threads[2].id, first.threads[0].id].join());

  // Undo
  const [a, b] = second.threads;
  await page.goto(`/?project=${second.project.id}&thread=${b.id}`);
  await there(row(a.id));
  await menu(row(first.threads[2].id));
  await page.click(`[data-pin-thread-action="${first.threads[2].id}"]`);
  await says("[data-hud-toast]", "Thread unpinned");
  await undoKey();
  check("⌘Z pins it again in its old place", (await kept(first.threads[2].id, (t) => t.pinned === 1)) && (await says("[data-hud-toast]", "Undone")));
  await page.ev(`${q("textarea")}.focus()`);
  await menu(row(a.id));
  await page.ev(`[...document.querySelectorAll('[role=menuitem]')].find((item) => item.innerText === 'Settle').click()`);
  await says("[data-hud-toast]", "Thread settled");
  await page.key("k", "m");
  await there("[data-command-palette] input");
  check("opening something else leaves the way back", !!(await page.ev(`!!${q("[data-toast-action-btn]")}`)));
  await page.key("Escape");
  await page.until("!document.querySelector('[data-command-palette]')");
  await page.ev(`${q("textarea")}.focus()`);
  await undoKey();
  check("⌘Z in the message box is left to the text", (await kept(a.id, (t) => t.status === "completed")) && !!(await page.ev(`!!${q("[data-toast-action-btn]")}`)));
  await page.ev("document.activeElement.blur()");
  await undoKey();
  check("and elsewhere it brings the settled thread back", (await kept(a.id, (t) => t.status === "active")) && (await says("[data-hud-toast]", "Undone")));

  // Snooze until a time
  await menu(row(a.id));
  await page.click(`[data-snooze-thread="${a.id}"]`);
  await there("[data-snooze-menu]");
  check("the menu says when each choice is", /9:00|09:00/.test(await text("[data-snooze=tomorrow]")));
  check("waiting for the agent is only offered while it works", !(await page.ev(`!!${q("[data-snooze=finished]")}`)));
  await page.click("[data-snooze=tomorrow]");
  check("a snoozed thread leaves its project", await gone(row(a.id)));
  check("the message says until when", await says("[data-hud-toast]", "Snoozed until tomorrow"));
  await page.click("[data-snoozed-toggle]");
  check("it waits in a list of its own", await says(`[data-snoozed-list] ${row(a.id)}`, "Until tomorrow"));

  // A date of one's own
  await menu(row(b.id));
  await page.click(`[data-snooze-thread="${b.id}"]`);
  await page.click("[data-snooze=date]");
  await there("[data-snooze-date] input");
  const setDate = (value) => page.ev(`(() => { const field = ${q("[data-snooze-date] input")}; Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(field, "${value}"); field.dispatchEvent(new Event("input", { bubbles: true })); })()`);
  await setDate("2020-01-01T10:00");
  check("a time that has passed can't be chosen", await page.until(`${q("[data-snooze-date] button")}.disabled`));
  await setDate("2099-03-04T10:30");
  await page.until(`!${q("[data-snooze-date] button")}.disabled`);
  await page.key("Enter");
  check("Enter snoozes until that date", await kept(b.id, (t) => t.snoozed_until?.startsWith("2099-03-0")));

  // Its time comes: only the clock is moved.
  sql("UPDATE threads SET snoozed_until = '2026-01-01T00:00:00Z' WHERE id = ?", a.id);
  const back = `(() => { const at = [...document.querySelectorAll('nav [data-thread-id]')].find((el) => el.dataset.threadId === "${a.id}" && !el.closest("[data-snoozed-list]")); return at?.innerText.includes("Back from snooze"); })()`;
  check("the thread comes back with a hint", await page.until(back, 9000));
  check("at the top of its project", (await shown(second.project.id))[0] === a.id);
  check("and a message offers to open it", await says("[data-hud-toast]", "is back from snooze"));
  const alerts = () => sandbox.api("GET", "/api/alerts");
  const noticed = (id) => poll(async () => (await alerts()).open.includes(id), 9000);
  check("and a notification says so", await noticed(a.id));
  await page.click(`${row(a.id)} [data-nav-row]`);
  check("opening it takes the hint away", (await page.until(`!(${back})`)) && (await kept(a.id, (t) => !t.woke_at)));

  // Two whose time comes together, one of them muted.
  const [c, d, e] = second.threads.slice(2);
  await sandbox.api("PUT", "/api/alerts/muted", { thread_id: b.id, muted: true });
  sql("UPDATE threads SET snoozed_until = '2026-01-01T00:00:00Z' WHERE id IN (?, ?)", b.id, d.id);
  check("a muted thread comes back without a notification", (await noticed(d.id)) && !(await saved(b.id)).snoozed_until && !(await alerts()).open.includes(b.id));
  check("and stays muted", (await alerts()).muted_threads.some((t) => t.id === b.id));
  await sandbox.api("PUT", "/api/alerts/muted", { thread_id: b.id, muted: false });

  // Several at once
  const press = async (selector, modifiers) => {
    const point = await at(selector);
    await mouse("mousePressed", point, { modifiers });
    await mouse("mouseReleased", point, { modifiers });
  };
  const picked = () => page.ev(`[...document.querySelectorAll("[data-picked]")].map((el) => el.dataset.threadId)`);
  await page.until(`!${q("[data-hud-toast]")}`, 8000);
  const order = await shown(second.project.id);
  await press(row(c.id), 4);
  check("⌘ click picks without opening", (await picked()).join() === c.id && (await page.ev("location.search")).includes(a.id));
  await press(row(order.at(-1)), 8);
  check("⇧ click picks everything between", (await picked()).join() === order.slice(order.indexOf(c.id)).join());
  await page.key("Escape");
  check("Escape clears the selection", (await gone("[data-selection-bar]")) && (await picked()).length === 0);
  await page.ev(`${q(`${row(order[0])} [data-nav-row]`)}.focus()`);
  await page.key("ArrowDown", "s");
  await page.key("ArrowDown", "s");
  check("⇧ and the arrows pick from the keyboard", (await picked()).join() === order.slice(0, 3).join());
  await page.key("Escape");
  for (const thread of [c, d, e]) await press(row(thread.id), 4);
  check("the bar counts them", (await text("[data-selection-bar] [role=status]")) === "3 selected");
  await page.click("[data-selection-settle]");
  check("all of them settle", (await kept(c.id, (t) => t.status === "completed")) && (await kept(e.id, (t) => t.status === "completed")));
  check("in one message", await says("[data-hud-toast]", "3 threads settled"));
  await undoKey();
  check("and one undo brings them all back", (await kept(c.id, (t) => t.status === "active")) && (await kept(d.id, (t) => t.status === "active")) && (await kept(e.id, (t) => t.status === "active")));

  await poll(async () => (await shown(second.project.id)).join() === order.join()); // The rows still move into their places.
  for (const thread of [c, d]) await press(row(thread.id), 4);
  await page.click("[data-selection-more]");
  await page.click("[data-selection-mute=true]");
  const muted = async () => (await alerts()).muted_threads.map((t) => t.id).sort().join();
  check("several are muted at once", (await says("[data-hud-toast]", "No more notifications from 2 threads")) && (await muted()) === [c.id, d.id].sort().join());
  await page.click("[data-selection-more]");
  await page.click("[data-selection-mute=false]");
  check("and heard again", (await says("[data-hud-toast]", "Notifications from 2 threads are on again")) && (await muted()) === "");
  await page.click("[data-triage-filter=pinned]");
  check("what a filter hides is no longer picked", await gone("[data-selection-bar]"));
  await page.click("[data-triage-filter=all]");
  check("and isn't when it shows again", (await there(row(c.id))) && (await picked()).length === 0);

  // Dragging
  const drag = async (from, point) => {
    const start = await at(from);
    await mouse("mousePressed", start);
    await mouse("mouseMoved", { x: start.x + 4, y: start.y + 9 }, { buttons: 1 });
    await mouse("mouseMoved", point, { buttons: 1 });
    const words = await text("[data-drag-label]");
    await mouse("mouseReleased", point);
    return words;
  };
  const upper = await at(row(first.threads[2].id));
  const lower = await at(row(first.threads[0].id));
  await drag(row(first.threads[2].id), { x: lower.x, y: lower.bottom - 3 });
  check("dragging changes the order of pinned threads", (await kept(first.threads[0].id, (t) => t.pinned === 1)) && (await kept(first.threads[2].id, (t) => t.pinned === 2)) && upper.top < lower.top);
  check("and it shows while the pointer is still there", (await shown(first.project.id)).slice(0, 2).join() === [first.threads[0].id, first.threads[2].id].join());
  await page.ev(`${q(`${row(first.threads[2].id)} [data-nav-row]`)}.focus()`);
  await page.key("ArrowUp", "a");
  check("and so does ⌥↑", await kept(first.threads[2].id, (t) => t.pinned === 1));
  check("the row keeps the focus", await page.until(`document.activeElement.closest("[data-thread-id]")?.dataset.threadId === "${first.threads[2].id}"`, 2_000), await page.ev("document.activeElement.outerHTML.slice(0, 200)"));
  const target = `[data-project-id="${third.project.id}"]`;
  check("a dragged thread says where it goes", (await drag(row(c.id), await at(target))).includes("Move to Project 3"));
  check("and moves to that project", await kept(c.id, (t) => t.project_id === third.project.id));
  await says("[data-hud-toast]", "Moved to Project 3");
  check("its messages come along", (await sandbox.api("GET", `/api/threads/${c.id}/state`)).timeline.length > 0);
  await undoKey();
  check("undo moves it back", await kept(c.id, (t) => t.project_id === second.project.id));
  const projectOrder = () => page.ev(`[...document.querySelectorAll("nav [data-project-id]")].map((el) => el.dataset.projectId)`);
  const before = await projectOrder();
  const top = await at(`[data-project-id="${before[0]}"]`);
  await drag(`[data-project-id="${before[2]}"]`, { x: top.x, y: top.top + 2 });
  check("projects can be dragged into an order", await page.until(`document.querySelector("nav [data-project-id]").dataset.projectId === "${before[2]}"`));
  check("the message says that they stay there", await says("[data-hud-toast]", "Projects now stay in your order"));
  await page.goto("/");
  await there("nav [data-project-id]");
  check("which holds after a reload", (await projectOrder()).join() === [before[2], before[0], before[1]].join());

  // Files dropped on a thread
  await page.click(`${row(a.id)} [data-nav-row]`);
  await page.until(`location.search.includes("${a.id}")`);
  const dropOn = (selector) => page.ev(`(() => {
    const data = new DataTransfer();
    data.items.add(new File(["hello"], "notes.txt", { type: "text/plain" }));
    const target = ${q(selector)};
    const send = (type) => target.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data }));
    send("dragenter"); send("dragover");
    const marked = target.closest("[data-drop-target]") !== null;
    send("drop");
    return marked;
  })()`);
  check("a file held over a thread marks it", await dropOn(`${row(d.id)} [data-nav-row]`));
  check("dropping it opens that thread", await page.until(`location.search.includes("${d.id}")`));
  check("with the file attached", await says("[data-composer-shell]", "notes.txt"));
  await page.click(`${row(a.id)} [data-nav-row]`);
  check("and only there", await page.until(`location.search.includes("${a.id}") && !(${q("[data-composer-shell]")}?.innerText ?? "").includes("notes.txt")`));

  // A tab of its own
  await page.ev(`window.open = (url) => { window.__opened = url; }`);
  await menu(row(d.id));
  await page.click(`[data-own-window="${d.id}"]`);
  check("a thread opens in a tab of its own", (await page.ev("window.__opened"))?.includes(`thread=${d.id}&pane=1`));

  // Names
  const composer = "[data-composer-shell] textarea";
  const ask = async (words) => {
    await there(composer);
    await page.ev(`${q(composer)}.focus()`);
    await page.type(words);
    await page.key("Enter");
  };
  const open = () => page.ev(`new URLSearchParams(location.search).get("thread")`);
  await page.goto(`/?project=${third.project.id}&thread=${third.threads[4].id}`);
  await there(row(third.threads[4].id));
  await page.key("n", "m");
  await page.until(`!location.search.includes("${third.threads[4].id}")`);
  const fresh = await open();
  await page.click(`${row(third.threads[4].id)} [data-nav-row]`);
  await page.until(`location.search.includes("${third.threads[4].id}")`);
  await page.key("n", "m");
  check("an empty new thread is used again", (await page.until(`location.search.includes("${fresh}")`)) && (await nodes()).flatMap((node) => node.threads).filter((tn) => tn.thread.title === "New thread").length === 1);
  await ask("[[say Spacing of the login header]]");
  check("its first reply gives a thread its name", await kept(fresh, (t) => t.title === "Spacing of the login header" && t.named_by === "app"));

  // Without a project
  const palette = async (words) => {
    await page.key("k", "m");
    await there("[data-command-palette] input");
    await page.type(words);
    await page.until(`${q("[data-command-palette] [aria-selected=true]")}?.innerText.includes(${JSON.stringify(words)})`);
    await page.key("Enter");
  };
  await palette("Ask without a project");
  await page.until(`!location.search.includes("${fresh}")`);
  const question = await open();
  check("a question needs no project", (await saved(question)).project_id === "no-project");
  await ask("[[say Six times seven]]");
  check("it is answered", await kept(question, (t) => t.title === "Six times seven"));
  const scratch = (await saved(question)).worktree_path;
  writeFileSync(join(scratch, "answer.txt"), "42");
  // The message it was named after until now has the same words in it.
  await page.until(`(${q(row(question))}?.innerText ?? "").includes("Six times seven") && !${q(row(question))}.innerText.includes("[[")`);
  await menu(row(question));
  await page.click("[data-into-project]");
  await there("[data-create-project-title]");
  check("a project made of it is called the same", (await page.ev(`${q("[data-create-project-title]")}.value`)) === "Six times seven");
  await page.click("[data-create-project-submit]");
  check("the thread moves there", await kept(question, (t) => t.project_id !== "no-project"));
  const made = (await nodes()).find((node) => node.threads.some((tn) => tn.thread.id === question)).project;
  await there(`[data-project-id="${made.id}"]`);
  check("with its files", existsSync(join(made.workspace_root, "answer.txt")) && !existsSync(scratch));
  check("and no empty group stays behind", await gone('[data-project-id="no-project"]'));

  // Rules
  const old = first.threads[1];
  sql("UPDATE threads SET updated_at = '2026-01-01T00:00:00Z' WHERE id = ?", old.id);
  await page.key(",", "m");
  await there("[data-settings-tab=harness]");
  await page.click("[data-settings-tab=harness]");
  await there("[data-settle-after]");
  await page.ev(`(() => { const field = ${q("[data-settle-after]")}; field.value = "30"; field.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  check("a rule settles what nobody used", await kept(old.id, (t) => t.status === "completed"));
  check("and says so", await says("[data-rule-run]", "nobody had used"));
  await page.click("[data-rule-run] button");
  check("which can be undone", await kept(old.id, (t) => t.status === "active"));
  await sandbox.api("PUT", "/api/threads/rules", { settle_after_days: 30 });
  check("for good", (await saved(old.id)).status === "active");

  check("no errors on the page", page.errors.length === 0, page.errors.join("\n"));

  // On a phone
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${second.project.id}&thread=${a.id}`);
  await phone.click("[data-show-sidebar-btn]");
  await phone.until(`${q(`[data-drawer=nav] ${row(b.id)}`)} || ${q(`[data-drawer=nav] ${row(d.id)}`)}`);
  await phone.settled();
  const finger = await phone.ev(`(() => { const pressed = document.querySelector('[data-drawer=nav] ${row(d.id)}'); pressed.scrollIntoView({ block: "center" }); const box = pressed.getBoundingClientRect(); return { x: box.left + 80, y: box.top + box.height / 2 }; })()`);
  const dots = await phone.ev(`(() => { const box = document.querySelector('[data-drawer=nav] ${row(d.id)} [aria-haspopup]').getBoundingClientRect(); return { x: box.left + box.width / 2, y: box.top + box.height / 2 }; })()`);
  await phone.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [dots] });
  await sleep(700); // Longer than a long press.
  await phone.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  check("a slow press on its dots opens the menu", (await phone.until(`!!${q(`[data-snooze-thread="${d.id}"]`)}`)) && !(await phone.ev(`!!${q("[data-picked]")}`)));
  await phone.key("Escape");
  await phone.until(`!${q("[role=menu]")}`);
  await phone.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [finger] });
  check("a long press picks a thread", await phone.until(`document.querySelector('[data-picked]')?.dataset.threadId === "${d.id}"`));
  await phone.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await phone.click(`[data-drawer=nav] ${row(e.id)} [data-nav-row]`);
  check("and a tap adds another", await phone.until(`document.querySelectorAll("[data-picked]").length === 2 && !!${q("[data-drawer=nav]")}`));
  check("no errors on the phone", phone.errors.length === 0, phone.errors.join("\n"));
}
