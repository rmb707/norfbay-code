// Project helpers can be working even when all its chats are idle.
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { frontierFixture: true, projects: 2, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const { api, base } = sandbox;
  const [home, other] = sandbox.projects;
  const endpoint = "/api/loops/" + other.project.id;
  const draft = {
    goal: "Map and combat review", tasks: [
      { title: "Check the road network [[wait 25]]" },
      { title: "Review combat footage [[wait 25]]" },
    ], parallel: 2, budget: 5, interval_minutes: 0, provider_id: "mock",
  };
  const { loop } = await api("POST", endpoint, draft);
  const { loop: second } = await api("POST", endpoint, { ...draft, goal: "Review delivery receipts" });
  const denied = await fetch(base + "/api/loops/sidebar/summary", {
    headers: { "x-nb-key": sandbox.key, "x-nb-asker": home.threads[0].id },
  });
  check("agents cannot see other projects' sidebar goals", denied.status === 403, denied.status);
  const act = (id, action) => api("POST", endpoint + "/" + id, { action });
  await act(loop.id, "start");
  const read = async () => (await api("GET", endpoint)).loops.find(l => l.id === loop.id);
  check("workers are active before any chat is opened", await poll(async () =>
    (await read()).tasks.filter(t => t.worker && t.status === "running").length === 2, 15000));
  const summary = (await api("GET", "/api/loops/sidebar/summary")).loops.find(l => l.id === loop.id);
  check("navigation contains progress without task evidence", summary.running === 2 && summary.total === 3 &&
    summary.done === 0 && !summary.tasks && !summary.events, summary);
  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${home.project.id}&thread=${home.threads[0].id}`);
  const row = `[data-loop-row="${loop.id}"]`;
  const otherRow = `[data-loop-row="${second.id}"]`;
  const shown = `document.querySelector('${row}')`;
  check("active work appears under its project from another chat", await page.until(`${shown}?.innerText.includes("2 agents working")`));
  await page.click('[data-triage-filter="running"]');
  check("Running shows the loop but excludes paused plans", await page.until(`${shown} && !document.querySelector('${otherRow}')`));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "loop-running.jpg"));
  await page.click(row);
  check("the selected loop opens even when another plan is newer", await page.until("document.querySelector('[data-loops-panel]')?.innerText.includes('Map and combat review')"));
  check("each active worker has a direct link", await page.until("document.querySelectorAll('[data-open-loop-agent]').length === 2"));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "loop-agents.jpg"));
  await page.click("[data-open-loop-agent]");
  check("the chosen worker opens in the Agents panel", await page.until("document.querySelector('[data-agents-panel]')?.innerText.includes('Map and combat review')", 12000));
  await act(loop.id, "stop");
  await act(second.id, "delete");
  check("stopped work leaves Running", await page.until(`!${shown}`, 15000));
  const {loop: needs} = await api("POST", endpoint, {
    ...draft, goal:"Check the missing evidence [[say Missing evidence.\nVERDICT: FIX]]",
    tasks: [{ title: "Check the report" }],
  });
  await act(needs.id, "start");
  await page.click('[data-triage-filter="needs_me"]');
  check("a failed review stays visible after workers exit", await page.until(
    `document.querySelector('[data-loop-row="${needs.id}"]')?.innerText.includes("Needs you")`, 30000));
  await page.click(`[data-loop-row="${needs.id}"]`);
  check("blocked work opens with a retry action", await page.until(
    "document.querySelector('[data-loops-panel]')?.innerText.includes('Retry')"));
  check("the page has no uncaught errors", !page.errors.length, page.errors);
  await page.close();
}
