// Worktrees and checkpoints: what happens is said first, and can be undone.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { button, DIALOG, poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 4 };

export default async function (kit) {
  await worktree(kit);
  await rewind(kit);
}

async function worktree({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const { thread } = await sandbox.api("POST", `/api/threads/${threads[2].id}/worktree/enable`, {});
  const file = join(thread.worktree_path, "idea.txt");
  writeFileSync(file, "keep me\n");
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  check("the bar says what is in the worktree", await page.until(`document.querySelector('[data-worktree-summary]')?.textContent.includes("1 file not committed")`, 10_000));

  await page.ev(`document.querySelector('[data-workspace-mode-option="local"]').click()`);
  check("switching to Local says what is lost", await page.until(`${DIALOG}?.textContent.includes("1 changed file that isn't committed")`));
  check("and has not deleted anything yet", existsSync(file));
  await page.key("Escape");
  check("Escape keeps the worktree", (await page.until(`!${DIALOG}`)) && existsSync(file));

  await page.click('[aria-label="Discard worktree"]');
  await page.until("document.querySelector('[data-worktree-discard-confirm]')");
  await page.click("[data-worktree-discard-confirm]");
  check("discarding removes the folder", await poll(() => !existsSync(thread.worktree_path)));
  await page.until(button("Undo"));
  await page.ev(`${button("Undo")}.click()`);
  check("Undo brings back the uncommitted file", await poll(() => existsSync(file) && readFileSync(file, "utf8") === "keep me\n"));

  await page.until(`document.querySelector('[data-worktree-summary]')?.textContent.includes("1 file not committed")`);
  execFileSync("git", ["-C", dir, "config", "user.name", "Test"]);
  execFileSync("git", ["-C", dir, "config", "user.email", "test@example.com"]);
  await page.ev(`${button("Merge", `document.querySelector('[data-thread-worktree-bar]')`)}.click()`);
  check("merging says it commits first", await page.until(`document.querySelector('[data-worktree-merge-steps]')?.textContent.includes("1 changed file is committed first")`));
  await page.key("Enter");
  await page.ev(`${button("Merge", DIALOG)}?.click()`);
  check("then the work is in the project folder", await poll(() => existsSync(join(dir, "idea.txt")) && !existsSync(thread.worktree_path)));
  check("no page errors in worktrees", page.errors.length === 0, page.errors.join("; "));
}

async function rewind({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[1];
  const at = (name) => join(dir, name);
  writeFileSync(at("plan.txt"), "first\n");
  const page = await chrome.page(sandbox.base, "laptop");
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.click("[data-title-menu]");
  await page.click("[data-checkpoint-history-button]");
  await page.until(button("Save one now"));
  await page.ev(`${button("Save one now")}.click()`);
  check("a checkpoint can be saved", await page.until("document.querySelector('[data-checkpoint-row]')"));
  writeFileSync(at("plan.txt"), "second\n");
  writeFileSync(at("extra.txt"), "new\n");
  await page.click("[data-checkpoint-row]");
  const text = `(document.querySelector('[data-rewind-files]')?.textContent ?? "")`;
  check("a rewind lists the files first", await page.until(`${text}.includes("2 files change") && ${text}.includes("extra.txt is removed") && ${text}.includes("plan.txt changes back")`));
  await page.click("[data-rewind-confirm]");
  check("then does it", await poll(() => readFileSync(at("plan.txt"), "utf8") === "first\n" && !existsSync(at("extra.txt"))));
  await page.until(button("Undo for files"));
  await page.ev(`${button("Undo for files")}.click()`);
  check("and it can be undone", await poll(() => readFileSync(at("plan.txt"), "utf8") === "second\n" && existsSync(at("extra.txt"))));
  check("no page errors in checkpoints", page.errors.length === 0, page.errors.join("; "));
}
