// Deleting a project from its menu: only in NB Code, or with its folder. A folder that holds more stays.
import { execFileSync } from "node:child_process";
import { appendFileSync, existsSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DIALOG } from "../helpers.mjs";

export const options = { projects: 5, threads: 2, messages: 4 };

export default async function ({ sandbox, chrome, check }) {
  const { api, home, root } = sandbox;
  const [changed, plain, whole, busy, hidden] = sandbox.projects;
  const page = await chrome.page(sandbox.base);
  const says = (words) => page.until(`${DIALOG}?.innerText.includes(${JSON.stringify(words)})`);
  const known = async (project) => (await api("GET", "/api/projects")).projects.some((it) => it.id === project.id);
  const shown = (project) => `document.querySelector('[data-project-id="${project.id}"]')`;
  const refused = (path) => api("DELETE", path).then(() => "", (error) => error.message);
  const confirm = ({ project }) => `[data-delete-project-confirm="${project.id}"]`;
  const ask = async ({ project }) => {
    await page.ev(`document.querySelector('[data-project-menu-btn="${project.id}"]').click()`);
    await page.click(`[data-delete-project="${project.id}"]`);
    await page.until(`${DIALOG}?.querySelector("[data-deletion-contents]")`);
  };
  const withFolder = () => page.click('[data-delete-from-disk="true"]');

  await page.goto(`/?project=${plain.project.id}&thread=${plain.threads[0].id}`);
  await page.until(shown(changed.project));

  // What is said before anything happens.
  appendFileSync(join(changed.dir, ".git", "info", "exclude"), "\n.env\n");
  writeFileSync(join(changed.dir, ".env"), "KEY=1");
  await ask(changed);
  check("the folder stays unless the person chooses otherwise", (await page.ev(`document.querySelector('[data-delete-from-disk="false"]').checked`)) && (await says("The project folder and its worktrees stay as they are")));
  await withFolder();
  check("choosing the folder says what is only there", await page.until(`document.querySelector("[data-only-here]")?.innerText === "Only in this folder: 2 uncommitted changes and 1 commit not pushed anywhere."`), await page.ev(`${DIALOG}.innerText`));
  check("and what Git leaves out", (await page.ev(`document.querySelector("[data-ignored-here]")?.innerText`)) === "Git leaves these out, so they may be nowhere else: .env.");
  check("and where the folder goes", (await says(changed.dir)) && (await says("to the Trash")) && (await says("Delete project and folder")));
  await page.key("Escape");
  check("Escape deletes nothing", (await page.until(`!${DIALOG}`)) && (await known(changed.project)) && existsSync(changed.dir));

  // Only in NB Code.
  await ask(plain);
  await page.click(confirm(plain));
  check("a removed project leaves the list and the page", await page.until(`!${DIALOG} && !${shown(plain.project)} && !location.search.includes("${plain.project.id}")`, 15_000), await page.ev("location.search"));
  check("its folder stays", !(await known(plain.project)) && readFileSync(join(plain.dir, "README.md"), "utf8").includes("Project 2"));

  // With the folder, and the worktree that a thread of it had.
  const { thread } = await api("POST", `/api/threads/${whole.threads[0].id}/worktree/enable`, {});
  writeFileSync(join(thread.worktree_path, "idea.txt"), "an idea");
  await ask(whole);
  await withFolder();
  check("work in a worktree counts too", (await says("1 uncommitted change and 1 commit not pushed anywhere")) && (await says("1 worktree of its threads goes to the Trash too")), await page.ev(`${DIALOG}.innerText`));
  writeFileSync(join(home, "Trash"), "in the way");
  await page.click(confirm(whole));
  check("when the folder can't go to the Trash, both stay", (await says("so the project is still here")) && existsSync(whole.dir) && existsSync(thread.worktree_path) && (await known(whole.project)), await page.ev(`${DIALOG}.innerText`));
  rmSync(join(home, "Trash"));
  await page.click(confirm(whole));
  check("the project goes with its folder and its worktree", (await page.until(`!${DIALOG} && !${shown(whole.project)}`, 15_000)) && !(await known(whole.project)) && !existsSync(whole.dir) && !existsSync(thread.worktree_path));
  const trash = join(home, "Trash", "files");
  const kept = readdirSync(trash);
  check("both can be taken out of the Trash", kept.length === 2 && kept.some((name) => existsSync(join(trash, name, "idea.txt"))) && readFileSync(join(trash, "project-3", "README.md"), "utf8").includes("Project 3"), kept);

  // What must not go.
  const { project: all } = await api("POST", "/api/projects", { title: "Everything", workspace_root: join(root, "work"), default_provider: "mock", default_model: "mock-1" });
  await page.goto("/");
  await page.until(shown(all));
  await ask({ project: all });
  check("a folder with other projects in it can't be chosen", (await says("Other projects are in it too: ")) && (await page.ev(`document.querySelector('[data-delete-from-disk="true"]').disabled`)));
  await page.key("Escape");
  await page.until(`!${DIALOG}`);
  const why = await refused(`/api/projects/${all.id}?from_disk=true`);
  check("nor deleted past the window", why.includes("409") && why.includes("Other projects") && existsSync(busy.dir) && (await known(all)), why);
  await api("POST", `/api/threads/${busy.threads[0].id}/send`, { content: "[[wait 60]] Take your time" });
  await ask(busy);
  await withFolder();
  await says("Only in this folder");
  await page.click(confirm(busy));
  check("a project that is being worked on stays, and it says why", (await says("Stop it first")) && existsSync(busy.dir) && (await known(busy.project)));
  await page.key("Escape");

  // On a phone both choices and the button fit, with every warning.
  const phone = await chrome.page(sandbox.base, "phone", { theme: "light" });
  await phone.goto(`/?project=${changed.project.id}`);
  await phone.ev(`document.querySelector('[aria-label="Show sidebar"]').click()`);
  const row = `document.querySelector('[data-drawer=nav] [data-project-menu-btn="${changed.project.id}"]')`;
  await phone.until(row);
  await phone.ev(`${row}.click()`);
  await phone.until(`document.querySelector('[data-delete-project="${changed.project.id}"]')`);
  await phone.click(`[data-delete-project="${changed.project.id}"]`);
  await phone.click('[data-delete-from-disk="true"]');
  await phone.until(`document.querySelector("[data-only-here]")`);
  const fits = await phone.ev(`[...document.querySelector("[data-only-here]").closest("[role=dialog]").querySelectorAll("label, [data-only-here], [data-ignored-here], [data-delete-project-confirm]")].map((it) => it.getBoundingClientRect()).map((box) => box.left >= 0 && box.right <= innerWidth && box.bottom <= innerHeight)`);
  check("it all fits on a phone", fits.length === 5 && fits.every(Boolean), fits);
  await phone.close();

  // A hidden project has the same choice.
  await api("DELETE", `/api/projects/${all.id}`);
  await api("POST", `/api/projects/${hidden.project.id}/archive`, { archived: true });
  execFileSync("git", ["-C", hidden.dir, "worktree", "add", "-q", join(root, "beside")]);
  await page.goto("/");
  await page.click("[data-sidebar-view-btn]");
  await page.click("[data-open-organizer]");
  await page.until("document.querySelector('[data-organizer-view=hidden]')?.innerText.includes('1')");
  await page.click("[data-organizer-view=hidden]");
  await page.click(`[data-delete-project="${hidden.project.id}"]`);
  await withFolder();
  check("worktrees in other places are named", await page.until(`document.querySelector("dialog").innerText.includes("Worktrees in other places stop working") && document.querySelector("dialog").innerText.includes("beside")`));
  await page.click(confirm(hidden));
  check("a hidden project goes with its folder", (await page.until(`document.querySelector("dialog").innerText.includes("No hidden projects")`, 15_000)) && !existsSync(hidden.dir));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
