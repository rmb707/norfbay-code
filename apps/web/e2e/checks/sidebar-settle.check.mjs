// Settling or starting a thread elsewhere in the list leaves the list where it is, and nothing leads back to the thread before.
import { poll } from "../helpers.mjs";

export const options = { projects: 4, threads: 5, messages: 2 };

const NAV = "document.querySelector('[aria-label=\"Projects and threads\"]')";
const OPEN = "new URLSearchParams(location.search).get('thread')";
const row = (id) => `[data-thread-id="${id}"]`;
const THIS_COMPUTER = "document.querySelector('[data-start-thread-host]')";

/** With other computers on the tailnet the button asks which one to work on. The first is this one. */
async function startHere(page, projectId) {
  await page.until(`${THIS_COMPUTER} || document.querySelector('[data-new-thread-btn="${projectId}"]')?.getAttribute("aria-haspopup") !== "menu"`);
  await page.ev(`${THIS_COMPUTER}?.click()`);
}

export default async function ({ sandbox, chrome, check }) {
  const [home, ...others] = sandbox.projects;
  const [open] = home.threads;
  const start = `/?project=${home.project.id}&thread=${open.id}`;
  const tree = async () => (await sandbox.api("GET", "/api/workspace/tree")).nodes;
  const threadsOf = async (projectId) => (await tree()).find((node) => node.project.id === projectId).threads.map((tn) => tn.thread);

  const page = await chrome.page(sandbox.base);
  await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1180, height: 420, deviceScaleFactor: 1, mobile: false });
  await page.goto(start);
  // Safari and the Mac app focus the list when a button in it is pressed. Chrome focuses the button.
  await page.ev(`document.addEventListener("mousedown", (e) => {
    if (!${NAV}.contains(e.target)) return;
    e.preventDefault();
    ${NAV}.focus();
  })`);

  const away = `(() => { const list = ${NAV}.getBoundingClientRect(), it = document.querySelector(${JSON.stringify(row(open.id))}).getBoundingClientRect(); return it.bottom <= list.top || it.top >= list.bottom; })()`;
  const scrollAway = async () => {
    await page.ev(`(() => { const list = ${NAV}, it = document.querySelector(${JSON.stringify(row(open.id))}); const top = it.getBoundingClientRect().top - list.getBoundingClientRect().top + list.scrollTop; list.scrollTop = top > list.scrollHeight / 2 ? 0 : list.scrollHeight; })()`);
    await page.settled();
    return page.ev(away);
  };
  /** The buttons of a row are only there under the pointer. */
  const pressIn = async (holder, button) => {
    const [x, y] = await page.ev(`(() => { const b = document.querySelector(${JSON.stringify(holder)}).getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()`);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await page.until(`document.querySelector(${JSON.stringify(button)})?.checkVisibility()`);
    await page.click(button);
  };
  /** A row or project in the middle of what can be seen of the list, none of it from the open thread's project. */
  const inView = (selector, key) =>
    page.ev(`(() => { const list = ${NAV}.getBoundingClientRect(); return [...document.querySelectorAll(${JSON.stringify(selector)})].find((e) => { const b = e.getBoundingClientRect(); return b.top >= list.top && b.bottom <= list.bottom && !e.closest("[data-project-block]")?.querySelector('[data-project-id="${home.project.id}"]'); })?.dataset.${key}; })()`);

  for (const { project } of others) {
    const toggle = `[data-project-id="${project.id}"] [data-nav-toggle]`;
    if (await page.ev(`document.querySelector(${JSON.stringify(toggle)}).ariaExpanded === "false"`)) await page.click(toggle);
  }

  // Settle
  check("the open thread can be scrolled out of view", await scrollAway());
  const settled = await inView("[data-thread-id]", "threadId");
  await pressIn(row(settled), `[data-settle-thread="${settled}"]`);
  check("Settle settles the thread that was pressed", await poll(async () => (await tree()).flatMap((node) => node.threads).find((tn) => tn.thread.id === settled).thread.status === "completed"));
  await page.settled();
  check("and the list doesn't jump to the open thread", await page.ev(away));
  check("which stays open", (await page.ev(OPEN)) === open.id);

  // Settle from the menu
  await scrollAway();
  const second = await inView("[data-thread-id]", "threadId");
  await page.ev(`document.querySelector(${JSON.stringify(row(second))}).dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 90, clientY: 200 }))`);
  await page.until("document.querySelector('[role=menu]')");
  await page.ev("[...document.querySelectorAll('[role=menuitem]')].find((item) => item.innerText === 'Settle').click()");
  await poll(async () => (await tree()).flatMap((node) => node.threads).find((tn) => tn.thread.id === second).thread.status === "completed");
  await page.settled();
  check("nor after Settle in its menu", await page.ev(away));

  // New thread
  await scrollAway();
  const target = await inView("[data-project-id]", "projectId");
  await pressIn(`[data-project-id="${target}"]`, `[data-new-thread-btn="${target}"]`);
  await startHere(page, target);
  await page.until(`${OPEN} !== ${JSON.stringify(open.id)}`);
  await page.settled();
  const made = await page.ev(OPEN);
  check("a new thread in another project opens and stays", (await threadsOf(target)).some((thread) => thread.id === made) && (await page.until(`document.querySelector(${JSON.stringify(row(made))})`)));

  // A slow answer
  const slow = others.find(({ project }) => project.id !== target);
  const next = home.threads[1];
  const before = (await threadsOf(slow.project.id)).length;
  await page.ev(`(() => { const real = window.fetch; window.fetch = async (input, init) => { const answer = await real(input, init); if (init?.method === "POST" && String(input?.url ?? input).endsWith("/threads")) { await new Promise((done) => setTimeout(done, 1200)); window.answered = true; } return answer; }; })()`);
  await page.ev(`document.querySelector('[data-new-thread-btn="${slow.project.id}"]').click()`);
  await startHere(page, slow.project.id);
  await page.click(`${row(next.id)} [data-nav-row]`);
  await page.until("window.answered");
  await page.settled();
  check("a new thread that comes late doesn't take the place of the one opened meanwhile", (await page.ev(OPEN)) === next.id);
  check("and is in its project", (await threadsOf(slow.project.id)).length === before + 1);

  // On a phone the list closes first.
  const phone = await chrome.page(sandbox.base, "phone");
  await phone.goto(start);
  const last = others.find(({ project }) => project.id !== target && project.id !== slow.project.id);
  await phone.click("[data-show-sidebar-btn]");
  await phone.until("document.querySelector('[data-drawer=nav]') && history.state?.nbLayer");
  await phone.settled();
  await phone.click(`[data-new-thread-btn="${last.project.id}"]`);
  await startHere(phone, last.project.id);
  check("a new thread opens on a phone", await phone.until(`${OPEN} !== ${JSON.stringify(open.id)}`));
  await phone.settled();
  const onPhone = await phone.ev(OPEN);
  check("and stays in the address", (await threadsOf(last.project.id)).some((thread) => thread.id === onPhone));
  await phone.ev("history.back()");
  check("Back returns from it in one step", await phone.until(`${OPEN} === ${JSON.stringify(open.id)}`));

  check("nothing is logged as an error", page.errors.length + phone.errors.length === 0, [...page.errors, ...phone.errors].slice(0, 3));
}
