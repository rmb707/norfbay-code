import { join } from "node:path";
import { poll } from "../helpers.mjs";

// One chat for a larger piece of work: its threads stand under it, ask in its message box, and tell it when they are done.
export const options = { projects: 1, threads: 2, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { threads: [{ id: master }, other], project } = sandbox.projects[0];
  const post = (path, body) => sandbox.api("POST", path, body);
  const state = (id) => sandbox.api("GET", `/api/threads/${id}/state`);
  await sandbox.api("PATCH", `/api/threads/${master}`, { title: "Online shop", mode: "lead" });
  const mine = `[From [@Online shop](nb-thread://${master})]: `;
  const opens = async (title, work) => {
    const { thread } = await post(`/api/projects/${project.id}/threads`, { title, led_by: master });
    await post(`/api/threads/${thread.id}/send`, { content: mine + work });
    return thread.id;
  };
  const page = await chrome.page(sandbox.base);
  const goto = (id) => page.goto(`/?project=${project.id}&thread=${id}`);
  const row = `document.querySelector('[data-thread-id="${master}"]')`;
  const panel = "document.querySelector('[data-led-panel]')";
  const card = "document.querySelector('[data-composer-shell] [data-question]')";
  const chat = "document.querySelector('[data-timeline-scroll]').innerText";
  const shot = async (name) => process.env.E2E_SHOTS && page.shot(join(process.env.E2E_SHOTS, `${name}.jpg`));

  await goto(master);
  await page.click(".nb-composer-input");
  await page.type("[[say On it. Four threads take care of the shop.]] Build the online shop");
  await page.key("Enter");
  check("a master answers the person", await page.until(`${chat}.includes("On it. Four threads")`));
  const cart = await opens("Shopping cart", "[[say The cart keeps its items now. All 12 tests pass.]] Build the cart");
  await opens("Checkout page", "[[slow]] [[long]] Build the checkout");
  const shipping = await opens("Free shipping", "[[slow]] [[long]] Add free shipping");
  const photos = await opens("Product photos", "[[slow]] [[long]] Take in the photos");
  const asks = (id, question, options) => post(`/api/threads/${id}/ask`, { question, options, timeout_secs: 90 }).then((reply) => reply.answer);
  await poll(async () => (await state(photos)).active_run && (await state(shipping)).active_run);
  const answers = [asks(shipping, "Where should free shipping start?", ["At $50", "At $75", "Always free"]), asks(photos, "Crop all photos to squares?", ["Yes", "No"])];

  check("its row says who needs the person", await page.until(`${row}.dataset.leads === "4" && ${row}.innerText.includes("2 threads need you")`), await page.ev(`${row}.innerText`));
  check("its threads don't stand beside it in the list", await page.ev(`!document.querySelector('[data-sidebar] [data-thread-id="${cart}"], nav [data-thread-id="${cart}"]')`));
  check("the panel sorts them", await page.until(`/Needs you\\s*2/.test(${panel}?.innerText) && /Working\\s*1/.test(${panel}.innerText) && /Done\\s*1/.test(${panel}.innerText)`), await page.ev(`${panel}?.innerText`));
  check("the question of a thread is in the message box, with its name", await page.until(`${card}?.innerText.includes("Free shipping") && ${card}.innerText.includes("Where should free shipping start?") && ${card}.innerText.includes("1 of 2")`), await page.ev(`${card}?.innerText`));
  await shot("master");
  if (process.env.E2E_SHOTS) {
    for (const theme of ["light", "graphite", "midnight"]) {
      await page.ev(`document.documentElement.dataset.theme = "${theme}"`);
      await shot(`master-${theme}`);
    }
    await page.ev("document.documentElement.dataset.theme = 'obsidian'");
  }
  await page.click("[aria-label='The question of the next thread']");
  check("the next question is one click away", await page.until(`${card}?.innerText.includes("Crop all photos")`));
  await page.click("[aria-label='The question of the thread before']");
  await page.until(`${card}?.innerText.includes("free shipping start")`);
  await page.click("[data-question-option='1']");
  check("an answer goes to the thread that asked", (await answers[0]) === "At $75", await answers[0]);
  check("then the other question shows", await page.until(`${card}?.innerText.includes("Crop all photos") && !${card}.innerText.includes("of 2")`));
  await page.type("Yes, but keep the originals");
  await page.key("Enter");
  check("typed answers go there as well", (await answers[1]) === "Yes, but keep the originals");
  check("and none is left", await page.until(`!${card} && /Working\\s*3/.test(${panel}.innerText)`), await page.ev(`${panel}.innerText`));
  const typed = `document.querySelector(".nb-composer-input").dispatchEvent(new KeyboardEvent("keydown", { key: "∆", code: "KeyJ", altKey: true, bubbles: true, cancelable: true }))`;
  check("then the key for the next one writes its letter", await page.ev(typed));

  const heard = async () => (await state(master)).timeline.filter((item) => item.role === "user" && item.content.includes("I'm done."));
  check("the master hears by itself that a thread is done", await poll(async () => (await heard()).length === 1, 15_000));
  await poll(async () => !(await state(master)).active_run, 15_000);
  await post(`/api/threads/${master}/tell`, { text: "The **cart** is ready. All 12 tests pass." });
  check("what it tells the person shows at once", await page.until(`document.querySelector("[data-told]")?.innerText.includes("The cart is ready")`));
  // The page has asked for the chat, and what comes back is older than the message.
  await page.click(`[data-thread-id="${other.id}"]`);
  await page.until(`!${chat}.includes("Build the online shop")`);
  await page.ev(`(() => {
    const ask = window.fetch, held = new Promise((go) => (window.letGo = () => { window.fetch = ask; go(); }));
    window.fetch = async (url, init) => { const answer = await ask(url, init); if (String(url).includes("/threads/${master}/state")) { window.waits = (window.waits ?? 0) + 1; await held; window.waits--; } return answer; };
  })()`);
  await page.click(`[data-thread-id="${master}"]`);
  await page.until("window.waits > 0");
  await post(`/api/threads/${master}/tell`, { text: "The photos are cropped." });
  const says = `[...document.querySelectorAll("[data-told]")].some((one) => one.innerText.includes("The photos are cropped"))`;
  const came = await page.until(says);
  await page.ev("window.letGo()");
  await page.until("window.waits === 0");
  await page.settled();
  check("and an older answer that comes after it doesn't take it away", came && await page.ev(says), [came, await page.ev(chat)]);
  check("what it and its threads write to each other doesn't", await page.ev(`!${chat}.includes("I'm done.") && !${chat}.includes("Nothing new for you")`), await page.ev(chat));
  await shot("told");
  const feed = (level) => page.click(`[data-feed] [role=radio]:nth-child(${["quiet", "compact", "full"].indexOf(level) + 1})`);
  await feed("compact");
  check("a line says what a thread did, on request", await page.until(`/Shopping cart\\s*›\\s*Online shop:\\s*done/.test(document.querySelector('[data-flow-line="${cart}"]')?.innerText) && !${chat}.includes("Nothing new for you")`), await page.ev(chat));
  check("and who told the person what", await page.ev(`document.querySelector('[data-told-by]')?.innerText.includes("Online shop › you")`));
  await shot("compact");
  await feed("full");
  check("or the whole of its work shows", await page.until(`!document.querySelector("[data-flow-line]") && ${chat}.includes("I'm done.") && ${chat}.includes("Nothing new for you")`));
  await feed("quiet");
  await page.until(`!${chat}.includes("I'm done.")`);

  await controls();

  const toggle = `[data-thread-id="${master}"] [data-nav-toggle]`;
  await page.click(toggle);
  check("its threads unfold under it", await page.until(`document.querySelectorAll('[data-led-by="${master}"] [data-thread-id]').length === 4`));
  await shot("unfolded");
  await goto(master);
  check("and stay unfolded after a restart", await page.until(`document.querySelectorAll('[data-led-by="${master}"] [data-thread-id]').length === 4`));
  await post(`/api/projects/${project.id}/lanes`, { role: "scout", title: "Read the notes", prompt: "[[slow]] [[long]] Read", parent_thread_id: master, provider_id: "mock", model: "mock-1" });
  const own = `[...document.querySelectorAll('[data-nav-row="3"]')].some((one) => one.innerText.includes("Read the notes"))`;
  check("its own agents show with them", await page.until(own) && await page.until(`/Agents\\s*1/.test(document.querySelector("[data-led-overview]").innerText)`));
  await page.click(toggle);
  check("and are hidden with them", await page.until(`!${own} && !document.querySelector('[data-led-by="${master}"]')`));
  await page.click("[data-led-done]");
  await page.click(`[data-led-thread="${cart}"]`);
  check("a thread leads back to its master", await page.until(`document.querySelector('[data-open-leader="${master}"]') && ${chat}.includes("The cart keeps its items now")`));
  await shot("thread");
  await page.click("[data-open-leader]");
  check("and the master has its panel", await page.until(`!!${panel} && ${chat}.includes("Build the online shop")`));

  await page.ev(`document.querySelector('[data-thread-id="${other.id}"]').dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 260 }))`);
  await page.click(`[data-put-under="${master}"]`);
  check("another thread can be put under it", await page.until(`${row}.dataset.leads === "5" && /5 threads/.test(${panel}.innerText)`));

  await page.click(`[data-led-menu="${shipping}"]`);
  await page.click("[data-led-item=release]");
  check("and one can stand on its own again", await page.until(`${row}.dataset.leads === "4"`) && !(await state(shipping)).thread.led_by);
  // The notice before it offers "Undo" too.
  await page.until(`document.querySelector("[data-toast-action-btn]")?.parentElement.innerText.includes("stands on its own")`);
  await page.click("[data-toast-action-btn]");
  check("which can be undone", await page.until(`${row}.dataset.leads === "5"`));
  const before = (await heard()).length;
  await page.click("[data-stop-led]");
  check("its threads can be stopped together", await page.until(`${row}.innerText.includes("No threads working")`, 15_000), await page.ev(`${row}.innerText`));
  check("a master hears nothing more than it must", (await heard()).length === before);

  await tiers();
  await asNewDaemon();
  await makesMaster();

  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${master}`);
  check("on a phone the panel is folded", await phone.until(`${panel}?.dataset.ledPanel === "folded"`));
  await phone.click("[data-led-fold]");
  check("and opens over the chat", await phone.until(`${panel}.dataset.ledPanel === "over"`));
  // The row of quick buttons is for a pointer. Its menu has the same.
  const unfit = `[...document.querySelectorAll("[data-led-panel] button:not(.nb-inline-target)")].filter((one) => { const box = one.getBoundingClientRect(); return one.checkVisibility() && (box.height < 43 || box.right > innerWidth); }).map((one) => one.outerHTML.slice(0, 120)).join()`;
  for (const width of [390, 360]) {
    await phone.send("Emulation.setDeviceMetricsOverride", { width, height: 780, deviceScaleFactor: 2, mobile: true });
    await phone.settled();
    const found = await phone.ev(unfit);
    check(`at ${width} px nothing is too small for a finger or wider than the screen`, found === "", found);
  }
  await phone.click(`[data-led-menu="${cart}"], [data-led-done]`);
  if (!(await phone.ev(`!!document.querySelector("[data-led-actions]")`))) await phone.click(`[data-led-menu="${cart}"]`);
  await phone.click("[data-led-item=message]");
  check("a thread can be written to from there", await phone.until(`document.querySelector('[data-led-card="${cart}"] [data-led-open=message] input')`) && await phone.ev(`${panel}.dataset.ledPanel === "over"`));
  if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "phone.jpg"));
  check("nothing went wrong in the page", !page.errors.length && !phone.errors.length, [...page.errors, ...phone.errors]);

  async function act(id, what) {
    const menu = `[data-led-menu="${id}"]`, item = `[data-led-item="${what}"]`, isThere = `!!document.querySelector(${JSON.stringify(item)})`;
    await page.click(menu);
    if (!(await page.until(isThere, 2_000))) await page.click(menu); // the press on the menu can miss too
    if (!(await page.until(isThere))) throw new Error(`the menu has no ${what}`);
    // A list that moved right before the press takes the click beside the menu, which closes it.
    await page.click(item).catch(async (error) => {
      if (await page.ev(isThere)) throw error;
      await page.click(menu);
      await page.click(item);
    });
  }

  /** What can be done with a thread from its row, and with several at once. */
  async function controls() {
    const at = (id, inside = "") => `document.querySelector('[data-led-card="${id}"] ${inside}')`;
    const messages = async (id, words) => (await state(id)).timeline.filter((item) => item.role === "user" && item.content.includes(words)).length;
    await page.click("[data-led-done]");
    await act(cart, "peek");
    check("the latest reply of a thread shows in its row", await page.until(`${at(cart, "[data-led-reply]")}?.innerText.includes("The cart keeps its items now")`));
    await act(cart, "message");
    await page.type("[[say Added.]] Add a gift note");
    await page.key("Enter");
    check("a message reaches the thread without leaving the master", await poll(async () => (await messages(cart, "Add a gift note")) === 1) && await page.ev(`new URL(location).searchParams.get("thread") === "${master}"`));
    await poll(async () => !(await state(cart)).active_run, 15_000);

    await post("/api/settings/providers", { id: "spare", display_name: "Spare plan", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${sandbox.port + 1}/v1`, default_model: "quick-1", allowed_models: ["quick-1"] });
    await goto(master);
    await page.until(`!!${panel}`);
    if (!(await page.ev(`!!${at(cart)}`))) await page.click("[data-led-done]");
    await page.until(`!!${at(cart)}`);
    await act(cart, "model");
    const choose = (inside) => page.ev(`(() => { const list = ${inside}; Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(list, "spare"); list.dispatchEvent(new Event("change", { bubbles: true })); })()`);
    await choose(at(cart, "[aria-label=Provider]"));
    await page.click(`[data-led-card="${cart}"] [data-route-apply]`);
    check("a thread moves to another model", await poll(async () => (await state(cart)).thread.model === "quick-1"));

    await page.click("[data-broadcast-toggle]");
    await page.click("[data-broadcast] [role=radio]:nth-child(2)");
    check("nothing goes out while no thread is picked", await page.ev(`document.querySelector("[data-broadcast-text]").placeholder === "Pick threads in the list" && document.querySelector("[data-broadcast-send]").disabled`));
    for (const id of [cart, photos]) await page.click(`[data-led-pick="${id}"]`);
    await page.click("[data-broadcast-text]");
    await page.type("Use the new logo");
    await page.key("Enter");
    check("one message goes to the picked threads", await page.until(`document.querySelectorAll("[data-receipt]").length === 2 && !document.querySelector("[data-receipt=error]")`, 15_000), await page.ev(`document.querySelector("[data-broadcast]").innerText`));
    await shot("broadcast");
    // A busy thread gets it behind its reply.
    const reached = async (id) => (await messages(id, "Use the new logo")) + ((await state(id)).queued_thoughts ?? []).filter((one) => one.content.includes("Use the new logo")).length;
    check("and to no other", await poll(async () => (await reached(cart)) === 1) && (await reached(shipping)) === 0);
    await page.click("[data-broadcast-model]");
    await choose(`document.querySelector("[data-broadcast] [aria-label=Provider]")`);
    await page.click("[data-broadcast] [data-route-apply]");
    check("and the picked ones change their model together", await poll(async () => (await state(photos)).thread.model === "quick-1") && (await state(shipping)).thread.model === "mock-1", (await Promise.all([cart, photos, shipping].map(state))).map(({ thread }) => thread.model));
    await page.click("[data-broadcast-toggle]");
    // The master hears of that reply a moment after its end.
    await poll(async () => (await heard()).some((item) => item.content.includes("Here is the plan")), 15_000);
  }

  /** A master, a thread that leads as well, and what that one opened, with approvals and failures in the master's list. */
  async function tiers() {
    const { thread: sub } = await post(`/api/projects/${project.id}/threads`, { title: "Mail team", mode: "lead", led_by: master });
    const under = async (title, content) => {
      const { thread } = await post(`/api/projects/${project.id}/threads`, { title, led_by: sub.id });
      await post(`/api/threads/${thread.id}/send`, { content });
      return thread.id;
    };
    const pushes = await under("Send the code", '[[tool run_shell {"command":"git push origin main"}]] Push it');
    const fails = await under("Broken mail", "[[error 400]] Send it");
    const { lane } = await post(`/api/projects/${project.id}/lanes`, { role: "scout", title: "Find the texts", prompt: "[[say Found nine texts.]] Look", parent_thread_id: sub.id, provider_id: "mock", model: "mock-1" });
    const need = (id, inside = "") => `document.querySelector('[data-need="${id}"] ${inside}')`;
    check("an approval and a failure two levels down reach the master", await page.until(`${need(pushes, "[data-need-approve]")} && ${need(fails, "[data-need-retry]")}`, 20_000), await page.ev(`${panel}.innerText`));

    const jump = async () => {
      for (const type of ["rawKeyDown", "keyUp"]) await page.send("Input.dispatchKeyEvent", { type, key: "j", code: "KeyJ", modifiers: 1, windowsVirtualKeyCode: 74 });
      await page.ev("new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))");
      return page.ev(`document.activeElement?.closest("[data-need]")?.dataset.need`);
    };
    const went = [await jump(), await jump(), await jump()];
    check("a key goes from one to the next and around", went[0] && went[1] && went[0] !== went[1] && went[2] === went[0], went);

    // An agent at work opens what it stands in. Whoever reads there goes on reading when it is done.
    const { lane: reader } = await post(`/api/projects/${project.id}/lanes`, { role: "scout", title: "Read the shop", prompt: "[[wait 4]] [[say Read it.]] Look", parent_thread_id: sub.id, provider_id: "mock", model: "mock-1" });
    const reads = (inside) => `document.querySelector('[data-led-agent="${reader.id}"] ${inside}')`;
    await page.until(`${reads("[aria-label^=Working]")} || ${reads("[aria-label=Finished]")}`, 10_000);
    const wasAtWork = await page.ev(`!!${reads("[aria-label^=Working]")}`);
    await page.click(`[data-led-agent="${reader.id}"] button`);
    const opened = await page.until(reads("[data-led-output]"));
    const stays = await page.until(`${reads("[aria-label=Finished]")} && ${reads("[data-led-output]")}`, 15_000);
    check("what someone reads there stays when the agent is done", wasAtWork && opened && stays, [wasAtWork, opened, stays]);

    await page.ev(`document.querySelector('[data-led-unfold="${sub.id}"][aria-expanded=false]')?.click()`);
    const branch = `document.querySelector('[data-led-card="${sub.id}"]')`;
    check("threads and agents stand under the thread that opened them", await page.until(`${branch}?.querySelector('[data-led-card="${pushes}"]') && ${branch}.querySelector('[data-led-agent="${lane.id}"]') && ${branch}.querySelector("[data-led-under]")?.innerText.includes("2 threads")`), await page.ev(`${branch}?.innerText`));
    await poll(async () => (await sandbox.api("GET", `/api/projects/${project.id}/lanes/${lane.id}/timeline`)).lane.status !== "running", 15_000);
    await page.click(`[data-led-agent="${lane.id}"] button`);
    check("what an agent said is one click away", await page.until(`document.querySelector('[data-led-output="${lane.id}"]')?.innerText.includes("Found nine texts")`), await page.ev(`document.querySelector('[data-led-output="${lane.id}"]')?.innerText`));
    await shot("tiers");
    await page.click(`[data-led-unfold="${sub.id}"]`);
    await goto(master);
    check("a folded branch stays folded", await page.until(`${branch} && !document.querySelector('[data-led-card="${pushes}"]')`));

    const tries = async () => (await state(fails)).timeline.filter((item) => item.role === "user").length;
    const before = await tries();
    await page.click(`[data-need-retry="${fails}"]`);
    check("a failed thread tries again", await poll(async () => (await tries()) > before));
    // It leaves the list while it tries, which moves the others, and comes back after them.
    await page.until(`${need(pushes, "[data-need-deny]")}?.compareDocumentPosition(${need(fails, "[data-need-retry]")} ?? document) === Node.DOCUMENT_POSITION_FOLLOWING`);
    await page.click(`[data-need="${pushes}"] [data-need-deny]`);
    check("a no from the master's chat is final", await poll(async () => (await sandbox.api("GET", "/api/approvals")).approvals.length === 0) && await page.until(`!${need(pushes, "[data-need-approve]")}`));

    const slow = await under("Newsletter", "[[slow]] [[long]] Write it");
    await poll(async () => (await state(slow)).active_run);
    await page.until(`document.querySelector('[data-led-card="${sub.id}"] [data-led-under]')?.innerText.includes("1 working")`);
    await act(sub.id, "stop-all");
    check("a thread stops with all under it", await poll(async () => !(await state(slow)).active_run));
  }

  /** The routes that a newer daemon has, answered as it does. */
  async function asNewDaemon() {
    const next = await chrome.page(sandbox.base);
    const node = (thread_id, more) => ({ thread_id, title: "", kind: "task", mode: "build", status: "active", live_status: "idle", provider_id: "mock", model: "mock-1", effort: "", subagents: [], children: [], ...more });
    const answers = {
      [`${master}/tree`]: { root: node(master, { children: [node(cart, { elapsed_secs: 125 })] }), totals: { tokens_in: 480000, tokens_out: 18000, price_usd: 1.65 }, pending_inputs: [] },
      "/usage/headroom": { providers: [
        { provider_id: "empty", name: "Empty plan", status: "exhausted", remaining_pct: 0, reset_at: "2030-01-01T05:00:00Z", windows: [{ label: "5-hour", model: null, remaining_pct: 0, reset_at: null }] },
        { provider_id: "out", name: "Signed out plan", signed_in: false, status: "unknown", remaining_pct: null, reset_at: null, windows: [] },
        { provider_id: "spare", name: "Spare plan", status: "available", remaining_pct: 94, reset_at: null, windows: [] },
      ], recommended_order: [] },
      "/broadcast": { ok: true, sent: [{ thread_id: cart, title: "Shopping cart", status: "steered", error: null }, { thread_id: photos, title: "Product photos", status: "error", error: "It is archived" }] },
    };
    await next.send("Page.addScriptToEvaluateOnNewDocument", { source: `{ const real = window.fetch, answers = ${JSON.stringify(answers)}; window.asked = []; window.fetch = (url, init) => { const found = Object.keys(answers).find((end) => String(url).endsWith(end)); if (!found) return real(url, init); window.asked.push([found, init?.body ?? null]); return Promise.resolve(Response.json(answers[found])); }; }` });
    await next.goto(`/?project=${project.id}&thread=${master}`);
    check("the whole tree's tokens and cost show", await next.until(`/498k|498\\.0k/i.test(document.querySelector("[data-led-overview]")?.innerText) && document.querySelector("[data-led-overview]").innerText.includes("1.65")`), await next.ev(`document.querySelector("[data-led-overview]")?.innerText`));
    check("the plan with the most left comes first, a used up one says so, and one that is signed out doesn't show", await next.until(`[...document.querySelectorAll("[data-led-overview] [data-headroom]")].map((one) => one.dataset.headroom + one.dataset.headroomStatus).join() === "spareavailable,emptyexhausted" && document.querySelector("[data-headroom=empty]").innerText.includes("Used up")`));
    await next.click("[data-broadcast-toggle]");
    await next.click("[data-broadcast-text]");
    await next.type("Go on");
    await next.key("Enter");
    check("every thread's answer to a message shows", await next.until(`document.querySelector("[data-receipt=steered]") && document.querySelector("[data-receipt=error]")?.innerText.includes("It is archived")`));
    const sent = JSON.parse(await next.ev(`window.asked.find(([route]) => route === "/broadcast")[1]`));
    check("and it went to the threads the master opened", sent.content === "Go on" && sent.thread_ids.includes(cart) && sent.when_busy === "deliver", sent);
    if (process.env.E2E_SHOTS) await next.shot(join(process.env.E2E_SHOTS, "headroom.jpg"));
    check("nothing went wrong with a newer daemon", !next.errors.length, next.errors);
    await next.close();
  }

  /** A thread becomes the project's Master, and the project gets one from its own menu. */
  async function makesMaster() {
    // Its button shows once the pointer is on the row.
    const openMenu = () => page.ev(`document.querySelector('[data-project-menu-btn="${project.id}"]').click()`);
    await goto(other.id);
    await page.click("[data-title-menu]");
    await page.click("[data-header-make-master]");
    // A daemon without the route lets it lead in Master mode.
    check("a thread can be made the project's Master", await poll(async () => (await state(other.id)).thread.mode === "lead"));
    if ((await state(other.id)).thread.kind !== "master") {
      await openMenu();
      await page.click(`[data-make-master="${project.id}"]`);
    }
    check("the project's Master stands first in its list", await page.until(`document.querySelector('[data-project-block] [data-thread-id]')?.dataset.masterRow === "true"`));
    await goto(cart);
    await openMenu();
    await page.click("[data-open-master]");
    const id = await page.ev("document.querySelector('[data-master-row]').dataset.threadId");
    check("and opens from the project's menu", await page.until(`new URL(location).searchParams.get("thread") === "${id}"`));
    await sandbox.api("PATCH", `/api/threads/${id}`, { title: "Planner" });
    check("one with a name of its own is marked as the Master", await page.until(`document.querySelector('[data-thread-id="${id}"] [data-master-badge]')?.innerText === "Master" && document.querySelector('[data-thread-id="${id}"]').innerText.includes("Planner")`));
    await shot("project-master");
    await sandbox.api("PUT", `/api/projects/${project.id}/board`, { focus: "", thoughts: [], next_up: ["Write the imprint"], learned: [] });
    await goto(id);
    await page.click("[data-title-menu]");
    await page.click("[data-master-board]");
    await page.until(`document.querySelector("[data-board-action=thread]")`);
    await page.click("[data-board-action=thread]");
    check("a task of the board becomes a thread under the Master", await page.until(`document.querySelector('[data-thread-id="${id}"]').dataset.leads === "1"`), await page.ev("document.body.innerText.slice(0, 300)"));
    await page.ev(`window.__fetch = window.fetch, window.fetch = (url, init) => String(url).includes("/send") ? Promise.resolve(new Response('{"error":"No room"}', { status: 500, headers: { "content-type": "application/json" } })) : window.__fetch(url, init)`);
    await page.click("[data-board-action=thread]");
    const notice = `document.querySelector("[data-toast-action-btn]")?.parentElement.innerText`;
    check("a task that could not be sent says so", await page.until(`${notice}?.includes("No room")`), await page.ev(notice));
    await page.ev("window.fetch = window.__fetch");
    await page.click("[data-toast-action-btn]");
    check("and waits in the message box of its thread", await page.until(`new URL(location).searchParams.get("thread") !== "${id}" && document.querySelector(".nb-composer-input")?.value.includes("Write the imprint")`), await page.ev(`document.querySelector(".nb-composer-input")?.value`));
  }
}
