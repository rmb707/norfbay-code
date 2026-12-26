// A file and a changed line open in the chosen editor, and nothing outside the project does.
import { chmodSync, existsSync, mkdirSync, readFileSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { base, home, root, api, projects: [{ project, threads, dir }] } = sandbox;
  writeFileSync(join(root, "secret.txt"), "not yours\n");
  symlinkSync(join(root, "secret.txt"), join(dir, "link.txt"));
  const open = async (path, project_id = project.id) =>
    (await fetch(`${base}/api/editor/open`, { method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key }, body: JSON.stringify({ project_id, path }) })).status;
  check("a file beside the project is refused", (await open("../../secret.txt")) === 403);
  check("so is a link that leads there", (await open("link.txt")) === 403);
  check("and a project that isn't there", (await open("src/app.ts", "none")) === 404);

  // On a Mac the real editor would open.
  if (process.platform !== "linux") return;
  // In the first place NB Code looks for programs, a stand-in that notes what it was asked to open.
  const opened = join(root, "opened");
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  writeFileSync(join(home, ".local/bin/xdg-open"), `#!/bin/sh\nprintf '%s\\n' "$1" >> '${opened}'\n`);
  chmodSync(join(home, ".local/bin/xdg-open"), 0o755);
  await sandbox.restart("SIGTERM");
  const last = () => (existsSync(opened) ? readFileSync(opened, "utf8").trim().split("\n").at(-1) : "");
  const file = `${realpathSync(dir)}/src/app.ts`;
  const got = async (address) => check(`opens ${address.replace(file, "…/app.ts")}`, await poll(() => last() === address), last());

  const page = await chrome.page(base, "desktop");
  const url = `/?project=${project.id}&thread=${threads[0].id}`;
  await page.goto(url);
  await page.ev(`window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: "src/app.ts" } }))`);
  await page.until("document.querySelector('[data-open-in-editor]')", 15_000);
  // The view grows as it opens, and the button moves with it. On a busy computer that takes longer than a click waits.
  await page.until(`!document.getAnimations().some((one) => one.playState === "running" && one.effect?.target?.contains(document.querySelector("[data-open-in-editor]")))`, 15_000);
  await page.click("[data-open-in-editor]");
  await got(`vscode://file${file}:1:1`);

  await page.click("[data-choose-editor]");
  await page.until(`[...document.querySelectorAll('[role^="menuitem"]')].some((item) => item.textContent.includes("Zed"))`);
  await page.ev(`[...document.querySelectorAll('[role^="menuitem"]')].find((item) => item.textContent.includes("Zed")).click()`);
  await got(`zed://file${file}:1:1`);
  check("the choice is kept", (await api("GET", "/api/editor")).editor === "zed");

  await page.goto(`${url}&panel=diff`);
  await page.until(`document.querySelector('[data-diff-file="src/app.ts"]')`, 15_000);
  await page.ev(`(() => { const row = document.querySelector('[data-diff-file="src/app.ts"]'); if (!row.querySelector('[data-diff-line]')) row.querySelector('button').click(); })()`);
  const added = `[...document.querySelectorAll('[data-diff-line]')].find((row) => row.textContent.includes("added = 2"))`;
  check("a changed line offers it", await page.until(`${added}?.querySelector('[data-diff-line-open]')`, 15_000));
  // With the mouse, as the button only shows under it.
  await page.ev(`${added}.querySelector('[data-diff-line-open]').id = "open-line"`);
  await page.click("#open-line");
  check("which shows under the mouse", await page.until(`getComputedStyle(document.querySelector("#open-line")).opacity === "1"`));
  await got(`zed://file${file}:39:1`);
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
}
