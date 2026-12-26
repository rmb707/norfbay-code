// Finding, naming, putting away and bringing back threads and projects.
export const options = { projects: 4, threads: 9, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const [first, second, third] = sandbox.projects;
  const page = await chrome.page(sandbox.base);
  await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await page.goto(`/?project=${first.project.id}&thread=${first.threads[0].id}`);
  const row = (id) => `[data-thread-id="${id}"]`;
  const projectRow = (id) => `[data-project-id="${id}"]`;
  const there = (selector) => page.until(`!!document.querySelector(${JSON.stringify(selector)})`);
  const gone = (selector) => page.until(`!document.querySelector(${JSON.stringify(selector)})`);
  const text = (selector) => page.ev(`document.querySelector(${JSON.stringify(selector)})?.innerText ?? ""`);
  const focused = () => page.ev("document.activeElement?.closest('[data-thread-id]')?.dataset.threadId ?? document.activeElement?.closest('[data-project-id]')?.dataset.projectId ?? ''");
  const menu = (selector) => page.ev(`document.querySelector(${JSON.stringify(selector)}).dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 90, clientY: innerHeight - 20 }))`);
  const tree = async () => (await sandbox.api("GET", "/api/workspace/tree")).nodes;
  const saved = async (id) => (await tree()).flatMap((node) => node.threads).find((tn) => tn.thread.id === id)?.thread;
  const undo = async () => {
    await there("[data-toast-action-btn]");
    await page.click("[data-toast-action-btn]");
  };
  const type = async (selector, value) => {
    await page.ev(`document.querySelector(${JSON.stringify(selector)}).select()`);
    await page.type(value);
  };

  // Rows
  check("the open thread is shown in its project", await there(`${row(first.threads[0].id)} [aria-current]`));
  check("a long project shows its first threads and a way to the rest", (await page.ev("document.querySelectorAll('[data-thread-id]').length")) < 9 && (await text("nav")).includes("more thread"));

  // Keyboard
  await page.ev("document.querySelector('[aria-label=\"Projects and threads\"]').focus()");
  check("the list is one tab stop that starts at the open thread", (await focused()) === first.threads[0].id);
  await page.key("Home");
  const top = await focused();
  await page.key("ArrowLeft");
  check("left folds a project", await page.until(`document.querySelector('${projectRow(top)} [data-nav-toggle]').ariaExpanded === "false"`));
  await page.key("ArrowRight");
  await page.key("ArrowDown");
  check("right unfolds it and down reaches its threads", (await page.ev("!!document.activeElement.closest('[data-thread-id]')")) === true);

  // Menu
  await menu(row(first.threads[0].id));
  check("a right click opens the menu inside the window", await page.until("(() => { const box = document.querySelector('[role=menu]')?.getBoundingClientRect(); return !!box && box.top >= 0 && box.bottom <= innerHeight; })()"));
  await page.key("End");
  check("arrow keys walk the menu", (await page.ev("document.activeElement.innerText")).includes("Delete"));
  await page.key("Escape");
  check("Escape closes only the menu", (await gone("[role=menu]")) && (await page.ev("!!document.querySelector('nav')")));

  // Rename
  const renamed = first.threads[0].id;
  const rename = async () => { await menu(row(renamed)); await there("[role=menu]"); await page.key("Enter"); await there("[data-rename-thread-input]"); };
  await rename();
  await type("[data-rename-thread-input]", "Not this name");
  await page.key("Escape");
  await gone("[data-rename-thread-input]");
  check("Escape keeps the old name", (await saved(renamed)).title === first.threads[0].title);
  await rename();
  await type("[data-rename-thread-input]", "Fix the login_header");
  await page.key("Enter");
  check("Enter saves the new name", await page.until(`document.querySelector('${row(renamed)}')?.innerText.includes("Fix the login_header")`));

  // Settle and archive
  await menu(row(renamed));
  await page.ev("[...document.querySelectorAll('[role=menuitem]')].find((item) => item.innerText === 'Settle').click()");
  await page.until(`[...document.querySelectorAll('[role=status], [role=alert], body')].some((el) => el.innerText.includes("Thread settled"))`);
  check("a settled thread moves to the Settled list", await there(`[data-settled-list] ${row(renamed)}`));
  await menu(row(renamed));
  await page.click(`[data-archive-thread="${renamed}"]`);
  check("an archived thread leaves the list", await gone(row(renamed)));
  await undo();
  check("Undo puts it back where it was", await there(`[data-settled-list] ${row(renamed)}`));

  // Filter
  await page.click("[data-sidebar-view-btn]");
  await page.click("[data-sidebar-filter-btn]");
  await there("[data-sidebar-filter]");
  await page.type("login header");
  check("the filter needs every word and looks at names only", await page.until("document.querySelectorAll('[data-thread-id]').length === 1"));
  await page.key("ArrowDown");
  check("down moves from the filter into the list", await page.ev("!!document.activeElement.dataset.navRow"));
  await type("[data-sidebar-filter]", "nothing like this");
  check("no match says so and offers the message search", (await there("[data-triage-empty]")) && (await text("[data-triage-empty]")).includes("Search in messages"));
  await page.key("Escape");
  await page.key("Escape");
  check("Escape clears the filter, then closes it", await gone("[data-sidebar-filter]"));
  await page.click("[data-triage-filter=pinned]");
  check("an empty view explains itself", (await text("[data-triage-empty]")).includes("No pinned threads"));
  await page.click("[data-triage-filter=all]");

  // Projects
  await menu(projectRow(second.project.id));
  await page.click(`[data-rename-project="${second.project.id}"]`);
  await there("[data-rename-project-input]");
  await type("[data-rename-project-input]", "Garden");
  await page.key("Enter");
  check("a project can be renamed", await page.until(`document.querySelector('${projectRow(second.project.id)}')?.innerText.includes("Garden")`));
  await menu(projectRow(third.project.id));
  await page.click(`[data-hide-project="${third.project.id}"]`);
  check("a hidden project leaves the list", await gone(projectRow(third.project.id)));
  await undo();
  check("Undo shows it again with its threads", (await there(projectRow(third.project.id))) && (await tree()).find((node) => node.project.id === third.project.id).threads.length === 9);

  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
