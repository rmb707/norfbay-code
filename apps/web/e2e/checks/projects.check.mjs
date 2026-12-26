// The palette, message search, and adding, hiding and merging projects.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 2, threads: 3, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const [first, second] = sandbox.projects;
  const [open, other] = first.threads;
  const page = await chrome.page(sandbox.base);
  await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  await page.goto(`/?project=${first.project.id}&thread=${open.id}`);
  const there = (selector) => page.until(`!!document.querySelector(${JSON.stringify(selector)})`);
  const gone = (selector) => page.until(`!document.querySelector(${JSON.stringify(selector)})`);
  const says = (selector, words) => page.until(`document.querySelector(${JSON.stringify(selector)})?.innerText.includes(${JSON.stringify(words)})`);
  const press = (label) => page.ev(`[...document.querySelectorAll("button")].find((button) => button.innerText.trim() === ${JSON.stringify(label)}).click()`);
  const type = async (selector, value) => {
    await page.ev(`document.querySelector(${JSON.stringify(selector)}).focus(); document.querySelector(${JSON.stringify(selector)}).select()`);
    await page.type(value);
  };
  const projects = async () => (await sandbox.api("GET", "/api/projects")).projects;
  const at = async (root) => (await projects()).find((project) => project.workspace_root === root);
  const save = (title, root) => sandbox.api("POST", "/api/projects", { title, workspace_root: root, default_provider: "mock", default_model: "mock-1" });

  // Palette
  const palette = async (words) => {
    await page.key("k", "m");
    await there("[data-command-palette] input");
    await page.type(words);
  };
  await page.ev(`document.querySelector("textarea").focus()`);
  await palette("settings");
  check("typing a command's name puts it first", await says("[data-palette-row='0']", "Settings"));
  await page.key("Escape");
  check("Escape closes it and returns to the message box", (await gone("[data-command-palette]")) && (await page.until("document.activeElement.tagName === 'TEXTAREA'")));
  await palette("thread 2 project 1");
  check("a thread is found by its name and its project", (await says("[data-palette-row='0']", "Thread 2 about the header")) && (await says("[data-palette-row='0']", "Project 1")));
  await page.key("Enter");
  check("Enter opens it", (await gone("[data-command-palette]")) && (await page.until(`document.querySelector('[data-thread-id="${other.id}"] [aria-current]')`)));
  await palette("step 2");
  check("words from a message lead to the message search", await page.until(`[...document.querySelectorAll("[data-palette-row]")].some((row) => row.innerText.includes("Search messages for “step 2”"))`));
  await page.ev(`[...document.querySelectorAll("[data-palette-row]")].find((row) => row.innerText.includes("Search messages for")).click()`);

  // Message search
  const hit = `[data-global-search-hit="seed_${open.id}_2"]`;
  check("the message search starts with those words", await there(hit));
  check("and is ready for more typing", await page.until("document.activeElement.dataset.globalSearchInput"));
  check("and marks them", await page.until(`document.querySelector('${hit} mark')`));
  await page.click(hit);
  check("a result opens its thread at that message", (await gone("[data-global-search-modal]")) && (await page.until(`(() => { const box = document.querySelector('[data-timeline-item-id="seed_${open.id}_2"]')?.getBoundingClientRect(); return !!box && box.top < innerHeight && box.bottom > 0; })()`)));

  // Adding a project
  const dialog = "[data-create-project-modal]";
  const add = async (mode) => {
    await page.click("[data-new-project-trigger]");
    await there(dialog);
    await page.click(`[data-project-mode=${mode}]`);
  };
  const submit = "[data-create-project-submit]";
  const location = async (path) => {
    await page.ev(`(() => { const field = [...document.querySelectorAll("${dialog} label")].find((label) => label.innerText.startsWith("Location")).querySelector("input"); field.focus(); field.select(); })()`);
    await page.type(path);
  };
  await add("open");
  check("nothing can be opened before a folder is chosen", (await there("[data-folder-list] button")) && (await page.ev(`document.querySelector("${submit}").disabled`)));
  await type("[data-open-folder-path]", join(sandbox.root, "nowhere"));
  check("a folder that isn't there is said to be missing", await says("[data-folder-list]", "There is no folder"));
  await page.click(submit);
  check("and is not made into a project", (await says(dialog, "nowhere")) && !(await at(join(sandbox.root, "nowhere"))));
  // A name can end in a space, which the Finder does not show.
  const plain = join(sandbox.root, "work", "plain ");
  mkdirSync(plain);
  await type("[data-open-folder-path]", plain);
  check("a folder without git offers to start it", await says(dialog, "Start a git repository"));
  await page.click(submit);
  check("an existing folder becomes a project", (await gone(dialog)) && !!(await at(plain)) && existsSync(join(plain, ".git")));
  const { available } = await sandbox.api("GET", "/api/sandbox/status");
  const offer = `[...document.querySelectorAll("${dialog} label")].find((label) => label.innerText.startsWith("Keep agents in a sandbox"))`;
  check("it has no sandbox unless it is chosen", (await at(plain)).sandbox_mode === "off");
  await add("create");
  await type("[data-create-project-title]", "Été 2027");
  await location(join(sandbox.root, "work"));
  check("a sandbox is offered where there is one, and off", (await page.until(`${available} === !!${offer}`)) && (!available || (await page.ev(`!${offer}.querySelector("input").checked`))));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "new-project.jpg"));
  if (available) await page.ev(`${offer}.click()`);
  await page.click(submit);
  check("a new folder is made for a new project", (await gone(dialog)) && (await projects()).some((project) => project.title === "Été 2027" && existsSync(join(project.workspace_root, ".git"))));
  check("with the sandbox that was chosen", (await projects()).find((project) => project.title === "Été 2027").sandbox_mode === (available ? "workspace_write" : "off"));
  await add("clone");
  await type("[data-clone-url]", "--upload-pack=touch /tmp/no");
  await page.click(submit);
  check("a clone address that isn't one is refused in the dialog", await there(`${dialog} [role=alert]`));
  await type("[data-clone-url]", second.dir);
  await location(join(sandbox.root, "clones"));
  await page.click(submit);
  check("a repository is cloned into a project", (await gone(dialog)) && existsSync(join(sandbox.root, "clones", "project-2", "src", "app.ts")) && !!(await at(join(sandbox.root, "clones", "project-2"))));

  // Organizing
  const copies = ["one", "two"].map((name) => join(sandbox.root, "copies", name, "shop"));
  for (const root of copies) {
    mkdirSync(root, { recursive: true });
    execFileSync("git", ["-C", root, "init", "-q"]);
    execFileSync("git", ["-C", root, "remote", "add", "origin", "https://example.com/ana/shop.git"]);
    await save("Shop", root);
  }
  const names = ["a", "b"].map((name) => join(sandbox.root, "names", name, "notes"));
  for (const root of names) {
    mkdirSync(root, { recursive: true });
    await save("Notes", root);
  }
  await sandbox.api("POST", `/api/projects/${second.project.id}/archive`, { archived: true });
  await sandbox.api("GET", "/api/organizer/scan?refresh=true");
  await page.click("[data-sidebar-view-btn]");
  await page.click("[data-open-organizer]");
  check("folders that only share a name are pointed out", await says("dialog", "These only share a name"));
  await press("Merge all repository copies");
  await press("Merge 1 group");
  check("merging all copies leaves them alone", await page.until(`!document.querySelector("dialog").innerText.includes("example.com") && document.querySelector("dialog").innerText.includes("These only share a name")`));
  const left = await projects();
  check("one project is left of two copies", left.filter((project) => copies.includes(project.workspace_root)).length === 1 && left.filter((project) => names.includes(project.workspace_root)).length === 2);
  await page.click("[data-organizer-view=hidden]");
  await page.click(`[data-show-project="${second.project.id}"]`);
  check("a hidden project can be shown again", await there(`[data-project-id="${second.project.id}"]`));
  await page.key("Escape");
  await gone("dialog[open]");

  // Master agent
  const { thread: master } = await sandbox.api("POST", `/api/projects/${first.project.id}/master/enable`);
  const { timeline } = await sandbox.api("GET", `/api/threads/${master.id}/state`);
  check("a new master thread doesn't show other threads' messages", timeline.length === 0, timeline.length);
  await page.goto(`/?project=${first.project.id}&thread=${master.id}`);
  await page.until(`[...document.querySelectorAll("button")].some((button) => button.innerText.trim() === "Focus")`);
  await press("Focus");
  await there("[data-board-focus]");
  const board = (content) => sandbox.api("PUT", `/api/projects/${first.project.id}/board`, content);
  await board({ focus: "Launch", thoughts: [], next_up: [], learned: ["Written by an agent"] });
  await type("[aria-label='Add a task']", "Written by me");
  await page.key("Enter");
  check("adding to the board keeps what an agent just wrote", (await says("[aria-label='Lessons']", "Written by an agent")) && (await says("[aria-label='Next up']", "Written by me")));

  // Profiles
  for (const { id } of (await sandbox.api("GET", "/api/profiles")).profiles) await sandbox.api("DELETE", `/api/profiles/${id}`);
  check("deleted profiles stay deleted", (await sandbox.api("GET", "/api/profiles")).profiles.length === 0);

  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
