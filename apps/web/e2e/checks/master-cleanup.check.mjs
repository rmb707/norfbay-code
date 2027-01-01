import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { api, projects: [{ project, threads: [chat] }] } = sandbox;
  const master = () => api("POST", `/api/projects/${project.id}/master`, {});
  const { thread: { id } } = await master();
  const path = `/api/threads/${id}`;
  const state = () => api("GET", path + "/state");
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${id}`);
  await page.click(".nb-composer-input");
  await page.type("[[error 401]] Check the login");
  await page.key("Enter");
  check("the Master has a failed reply", await poll(async () => {
    const { timeline, active_run } = await state();
    return !active_run && JSON.parse(timeline.at(-1)?.metadata_json || "{}").failure?.cause === "sign_in";
  }, 15_000));

  const row = `[data-thread-id="${id}"]`;
  const menu = () => page.ev(`document.querySelector('[data-thread-menu-btn="${id}"]').click()`);
  const gone = () => page.until(`!document.querySelector('${row}')`);
  await menu();
  const actions = await page.until(`document.querySelector('[data-archive-thread="${id}"]') && document.querySelector('[data-delete-thread="${id}"]')`);
  check("the failed Master's menu offers Archive and Delete", actions);
  if (!actions) return;
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "master-cleanup.jpg"));
  await page.click(`[data-archive-thread="${id}"]`);
  check("archive removes the Master and turns it off", await gone() && await poll(async () => {
    const { project, thread } = await state();
    return !project.master_enabled && thread.status === "archived";
  }));
  await page.ev(`document.querySelector('[data-project-menu-btn="${project.id}"]').click()`);
  await page.until(`document.querySelector('[data-show-archived="${project.id}"]')`);
  await page.click(`[data-show-archived="${project.id}"]`);
  await page.until(`document.querySelector('[data-restore-thread="${id}"]')`);
  await page.click(`[data-restore-thread="${id}"]`);
  check("restore brings back the same Master", await page.until(`document.querySelector('${row}')?.dataset.masterRow === "true"`) && (await state()).project.master_enabled);
  await menu();
  await page.click(`[data-delete-thread="${id}"]`);
  check("deletion waits for confirmation", await page.until(`document.querySelector('[data-delete-thread-confirm="${id}"]')`) && (await state()).thread.id === id);
  await page.click(`[data-delete-thread-confirm="${id}"]`);
  check("confirmed deletion removes the Master", await gone() && await state().then(() => false, (e) => e.message.includes("404")));
  const other = await api("GET", `/api/threads/${chat.id}/state`);
  check("the project and its other chat remain", !other.project.master_enabled && other.thread.id === chat.id);
  const next = (await master()).thread.id;
  check("the next Master starts fresh", next !== id);
  await api("POST", `/api/threads/${next}/send`, { content: "[[slow]] Keep working" });
  check("a working Master cannot be deleted", await api("DELETE", `/api/threads/${next}`).then(() => false, (e) => e.message.includes("Stop it first")));
  const { failed } = await api("POST", "/api/threads/organize", { action: "archive", thread_ids: [next] });
  check("a working Master cannot be archived", failed[0]?.error.includes("Stop it first"));
  check("no page errors", !page.errors.length, page.errors);
}
