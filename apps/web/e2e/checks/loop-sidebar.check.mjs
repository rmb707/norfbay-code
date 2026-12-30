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
  check("one loop with two workers counts as one running thread", await page.until(
    `document.querySelector('[data-triage-filter="running"]').getAttribute("aria-label")==="Running, 1"`));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "loop-running.jpg"));
  await page.click(row);
  check("the selected loop opens even when another plan is newer", await page.until("document.querySelector('[data-loops-panel]')?.innerText.includes('Map and combat review')"));
  check("the thread has direct worker shortcuts without expanding tasks", await page.until(
    "document.querySelectorAll('[data-agent-shortcut]').length === 2 && document.querySelector('[data-toggle-loop]').getAttribute('aria-expanded') === 'false'"));
  await page.click("[data-toggle-loop]");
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
  await page.click(".nb-composer-input");
  await page.type("Unsent question");
  await page.click("[data-quick-guide]");
  check("retry uses the dock without taking the chat draft",await page.until(
    `document.activeElement.matches('[aria-label="Retry guidance"]') && !document.activeElement.value &&
      !document.querySelector('[data-composer-shell]').getClientRects().length`));
  await page.type("Draft only");
  await page.key("Escape");
  check("Escape returns to the untouched chat without launching",await page.until(
    `!document.querySelector('[data-loop-reply]') && document.querySelector('.nb-composer-input').value === "Unsent question"`) &&
    (await api("GET", endpoint)).loops.find(row=>row.id===needs.id).used===2);
  await page.click("[data-toggle-loop]");
  const tabs = '[aria-label="Loop details"]';
  await page.click(tabs + " button:first-child");
  await page.key("ArrowRight");
  check("keyboard navigation selects Activity", await page.until(
    `document.activeElement?.textContent === 'Activity' && document.activeElement.getAttribute("aria-checked") === 'true'`));
  await page.click("[data-toggle-loop]");
  await page.click("[data-loop-decision]");
  check("See blocker restores Tasks and focuses the decision from collapsed Activity", await page.until(
    `document.activeElement?.matches('[data-loop-status="blocked"] summary') && document.activeElement.getBoundingClientRect().height > 0`));
  check("a blocker opens inline without a second window",await page.until(
    `document.querySelector('[data-loop-status="blocked"] details[open]') && !document.querySelector('[role="dialog"]')`));
  const guidance = "Use the receipt in README.md";
  await page.click("[data-guide-retry]");
  check("the guidance draft belongs to this worker",await page.until(
    `document.activeElement.matches('[aria-label="Retry guidance"]') && document.activeElement.value === "Draft only"`));
  await page.click('[aria-label="Retry guidance"]');
  await page.ev(`document.activeElement.select()`);
  await page.type(guidance);
  await page.click(tabs + " button:last-child");
  await page.click("[data-loop-decision]");
  check("reviewing Activity keeps the unsent retry guidance", await page.until(
    `document.querySelector('[aria-label="Retry guidance"]')?.value === ${JSON.stringify(guidance)}`));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "loop-decision.jpg"));
  await page.click("[data-retry-guidance]");
  check("a reply to the blocker goes to the retry without editing the plan", await poll(async () => {
    const retry = (await api("GET", endpoint)).loops.find(row=>row.id===needs.id);
    if (retry.used !== 3 || !retry.tasks[1].lane_id) return false;
    const {lane} = await api("GET", `/api/projects/${other.project.id}/lanes/${retry.tasks[1].lane_id}/timeline`);
    return lane?.prompt.includes(guidance) && lane.agent_role==="reviewer" &&
      retry.tasks[0].status === "done" && !retry.tasks[1].command;
  }, 15000));
  check("the page has no uncaught errors", !page.errors.length, page.errors);
  await page.close();
}
