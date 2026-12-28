// The buttons that start a project's action again: they do it anew, also while it runs.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DIALOG, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, dir, threads } = sandbox.projects[0];
  const ran = () => (existsSync(join(dir, "ran.txt")) ? readFileSync(join(dir, "ran.txt"), "utf8").split("\n").length - 1 : 0);
  writeFileSync(join(dir, "nb.json"), JSON.stringify({ actions: { serve: "echo x >> ran.txt; echo up; sleep 300" } }));
  const at = `/api/projects/${project.id}/actions`;
  const { digest } = (await sandbox.api("GET", at)).actions[0];
  const { run } = await sandbox.api("POST", `${at}/run`, { action: "serve", digest });
  await sandbox.api("POST", `/api/action-runs/${run.id}/stop`);
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  const press = async (label) => {
    const mark = `(() => { document.querySelectorAll("[data-press]").forEach((e) => e.removeAttribute("data-press"));
      const found = [...document.querySelectorAll("button:enabled")].find((b) => (b.ariaLabel || b.innerText).trim() === ${JSON.stringify(label)});
      found?.setAttribute("data-press", ""); return Boolean(found); })()`;
    if (!(await page.until(mark, 10_000))) throw new Error(`there is no button "${label}"`);
    await page.click("[data-press]");
  };
  await page.key("k", "m");
  await page.until(DIALOG);
  await page.type("Actions");
  await page.key("Enter");
  await press("Run Serve");
  check("Run starts it", await poll(() => ran() === 2, 8000), `${ran()} runs`);
  await press("Restart Serve");
  check("Restart starts it anew", await poll(() => ran() === 3, 14_000), `${ran()} runs`);
  await press("Stop Serve");
  check("Stop, then Run again", await page.until(`document.querySelector("[data-action-strip=stopped]")`, 10_000));
  await press("Run again");
  check("runs it once more", await poll(() => ran() === 4, 8000), `${ran()} runs`);
}
