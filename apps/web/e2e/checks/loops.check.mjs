// A project can finish work without a master chat, including after a restart.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { button, poll } from "../helpers.mjs";

export const options = { frontierFixture: true, projects: 2, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const { api, base } = sandbox;
  const [{ project, threads: [thread] }, other] = sandbox.projects;
  const path = "/api/loops/" + project.id;
  const task = (title, depends_on = []) => ({ title, depends_on, command: "" });
  const draft = {
    goal: "Check the sample project. [[say Checked the sample project.\nVERDICT: PASS]]",
    tasks: [task("Inspect the header [[wait 2]]"), task("Check the result", [0])],
    parallel: 2, budget: 4, interval_minutes: 0, provider_id: "mock",
  };
  const list = async () => (await api("GET", path)).loops;
  const read = async (id) => (await list()).find((one) => one.id === id);
  const post = async (url, body, headers = {}) => (await fetch(base + url, {
    method: "POST", headers: { "content-type": "application/json", "x-nb-key": sandbox.key, ...headers },
    body: JSON.stringify(body),
  })).status;
  const agent = { "x-nb-asker": thread.id };

  const denied = await fetch(base + path, { headers: { "x-nb-key": sandbox.key, ...agent } });
  check("loop reports stay on the owner side", denied.status === 403);
  check("an agent cannot create a loop", await post(path, draft, agent) === 403);
  check("a task cannot depend on itself", await post(path, { ...draft, tasks: [task("Impossible", [0])] }) === 400);
  check("refused requests saved nothing", (await list()).length === 0);
  const { loop } = await api("POST", path, draft);
  const url = path + "/" + loop.id;
  check("an agent cannot start a saved loop", await post(url, { action: "start" }, agent) === 403);
  check("another project cannot see it", !(await api("GET", "/api/loops/" + other.project.id)).loops.length);
  await sandbox.restart("SIGTERM");
  const saved = await read(loop.id);
  check("the paused board survived, with no agents started", saved.status === "paused" && saved.used === 0 && saved.tasks.every((t) => !t.lane_id));
  check("the final check follows the plan", saved.tasks.length === 3 && saved.tasks[2].final_check && saved.tasks[1].depends_on.join() === "0");

  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.until("document.querySelector('[data-open-loops]')");
  await page.click("[data-open-loops]");
  const board = "document.querySelector('[data-loops-panel]')";
  check("the project board opens from a regular chat", await page.until(`${board}?.innerText.includes('Check the sample project')`));
  await page.click("[data-loop-start]");
  const firstAlone = await poll(async () => {
    const [first, next, final] = (await read(loop.id)).tasks;
    return first.status === "running" && first.lane_id && !next.lane_id && !final.lane_id;
  }, 15_000);
  check("spare capacity cannot start a dependent task early", firstAlone);
  check("the panel raised no errors", !page.errors.length, page.errors);
  await page.close();

  const finished = await poll(async () => (await read(loop.id)).status === "completed", 45_000);
  const done = await read(loop.id);
  check("the daemon finishes even when the board is closed", finished && done.tasks.every((t) => t.status === "done"), done.tasks.map((t) => [t.status, t.evidence]));
  const ids = done.tasks.map((t) => t.lane_id);
  check("two workers and an independent reviewer ran exactly once", done.used === 3 && ids.every(Boolean) && new Set(ids).size === 3, ids);

  const { loop: negative } = await api("POST", path, {
    ...draft, goal: "Find the missing file. [[say The file is missing.\nVERDICT: FIX]]", tasks: [task("Check the file")],
  });
  await api("POST", path + "/" + negative.id, { action: "start" });
  const blocked = await poll(async () => (await read(negative.id)).status === "blocked", 45_000);
  const rejected = await read(negative.id);
  check("a FIX verdict cannot complete a loop", blocked && rejected.tasks.at(-1).status === "blocked", rejected.tasks.map((t) => [t.status, t.evidence]));

  const next = await chrome.page(base, "desktop");
  await next.goto(`/?project=${other.project.id}&thread=${other.threads[0].id}`);
  await next.click("[data-open-loops]");
  const example = button("First hour", board);
  await next.until(example);
  await next.ev(`${example}.click()`);
  check("the editable pilot gives each worker its own task", await next.until("document.querySelectorAll('[data-loop-task]').length === 3"));
  await next.click("[data-loop-save]");
  check("saving the pilot makes no calls and waits for the owner", await next.until(`${board}?.innerText.includes("Paused")`));
  if (process.env.E2E_SHOTS) await next.shot(join(process.env.E2E_SHOTS, "loop-board.jpg"));
  await next.key("Escape");
  await next.click("[data-open-loops]");
  await next.click("[data-loop-new]");
  check("a draft focuses the goal and hides the previous composer", await next.until(
    `document.activeElement?.matches('[data-loop-goal]') && !document.querySelector('.nb-composer-input')?.getClientRects().length`));
  await next.ev(`${button("Channel health", board)}.click()`);
  check("the recurring preset starts as a draft", await next.until("document.querySelector('[data-loop-goal]').value.includes('publishing schedule')"));
  if (process.env.E2E_SHOTS) await next.shot(join(process.env.E2E_SHOTS, "loop-editor.jpg"));
  await next.close();
  const pilot = (await api("GET", "/api/loops/" + other.project.id)).loops;
  check("no pilot dispatch or unsaved board", pilot.length === 1 && !pilot[0].used && pilot[0].tasks[2].depends_on.join() === "0,1");

  const phone = await chrome.page(base, "phone");
  await phone.goto(`/?project=${other.project.id}&thread=${other.threads[0].id}`);
  await phone.click("[data-show-sidebar-btn]");
  await phone.click("[data-open-loops]");
  await phone.until("document.querySelector('[data-loop-start]')");
  check("the saved goal fits on a phone", await phone.ev(`!!${board} && ${board}.scrollWidth <= ${board}.clientWidth + 1`));
  if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "loop-phone.jpg"));
  await phone.click("[data-toggle-loop]");
  check("the phone keeps progress and the composer with tasks hidden", await phone.until(
    `${board}.querySelector('[role="progressbar"]').getBoundingClientRect().height > 0 &&
      ${board}.querySelector('[data-toggle-loop]').getAttribute("aria-expanded") === "false" &&
      document.querySelector('.nb-composer-input')?.getBoundingClientRect().height > 0`));
  check("the compact goal fits on a phone", await phone.ev(`${board}.scrollWidth <= ${board}.clientWidth + 1`));
  if (process.env.E2E_SHOTS) await phone.shot(join(process.env.E2E_SHOTS, "compact-phone.jpg"));
  await phone.close();
  const { loop: pair } = await api("POST", path, {
    ...draft, tasks: [task("Header [[wait 2]]"), task("Footer [[wait 2]]")], budget: 2,
  });
  const control = (id, action) => api("POST", path + "/" + id, {action});
  const starts = await Promise.all([post(path + "/" + pair.id, { action: "start" }), post(path + "/" + pair.id, { action: "start" })]);
  check("simultaneous starts only reserve the board once", starts.sort().join() === "200,400", starts);
  check("two independent tasks can work together", await poll(async () =>
    (await read(pair.id)).tasks.filter(t => t.status === "running").length === 2, 15_000));
  check("budget counts workers, including the final reviewer", await poll(async () => (await read(pair.id)).status === "budget", 25_000));
  await control(pair.id, "renew");
  check("the owner can approve the final launch", await poll(async () => (await read(pair.id)).status === "completed", 25_000));
  const { loop: revisit } = await api("POST", path, {
    ...draft, goal: "Check again. [[say Inspect the header again.\nRECHECK: 1\nVERDICT: FIX]]", tasks:[task("Look for the new header")],
  });
  await control(revisit.id, "start");
  const settled = await poll(async () => (await read(revisit.id)).status === "blocked", 45_000);
  const after = await read(revisit.id);
  check("a reviewer can request a fresh worker once, then needs the owner", settled && after.used === 4 &&
    after.tasks.every(t => t.attempts === 2) && new Set(after.events.filter(e=>e.lane_id).map(e=>e.lane_id)).size === 4, [after.used, after.status]);
  const { loop: monitor } = await api("POST",path,{
    ...draft,goal:"Flag any unverified outcomes. [[say Still missing.\nVERDICT: FIX]]",
    interval_minutes:60,tasks:[task("Report exceptions")],
  });
  await control(monitor.id,"start");
  const scheduledAgain = await poll(async () => (await read(monitor.id)).status==="scheduled",30000);
  const outcome=await read(monitor.id);
  check("a routine finding keeps the schedule without claiming success",scheduledAgain &&
    outcome.tasks.at(-1).status==="blocked" && outcome.next_at && outcome.used===2, [outcome.status,outcome.next_at]);
  await control(monitor.id,"stop");
  const { loop: decision } = await api("POST", path, {
    ...draft, goal: "Review the decision. [[say Permission needed.\nRECHECK: 1\nOWNER REQUIRED\nVERDICT: FIX]]",
    interval_minutes: 60, tasks: [task("Inspect the report")],
  });
  await control(decision.id, "start");
  const decisionHeld = await poll(async () => (await read(decision.id)).status === "blocked", 30_000);
  const pending = await read(decision.id);
  check("an owner decision overrides both recheck and scheduling", decisionHeld && pending.used === 2 && !pending.next_at,
    [pending.status, pending.used, pending.next_at]);
  await control(decision.id, "stop");
  const { loop: daily } = await api("POST", path, { ...draft, tasks: [task("Check today")], interval_minutes: 1440 });
  await control(daily.id, "start");
  check("a recurring loop waits for its next cycle", await poll(async () => (await read(daily.id)).status === "scheduled", 30_000));
  const scheduled = await read(daily.id);
  await control(daily.id, "pause");
  await sandbox.restart("SIGTERM");
  const paused = await read(daily.id);
  check("pause keeps the scheduled time and completed work", paused.status === "paused" && paused.used === 2 && paused.next_at === scheduled.next_at);
  await control(daily.id, "stop");
  check("stop remains terminal", await post(path + "/" + daily.id, {action:"start"}) === 400);
  await control(daily.id, "delete");
  check("the project can delete its own stopped board", !(await read(daily.id)));

  // Recreate the durable state of a crash before the reserved worker was inserted.
  const { loop: interrupted } = await api("POST", path, draft);
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { timeout: 15_000 });
  try {
    db.exec("PRAGMA busy_timeout=5000");
    db.prepare("UPDATE project_loops SET active=1,revision=revision+1,body=json_set(body,'$.status','running','$.used',1,'$.tasks[0].status','running','$.tasks[0].lane_id','lane_loop_interrupted') WHERE id=?").run(interrupted.id);
  } finally {
    db.close();
  }
  await sandbox.restart("SIGTERM");
  const recovered = await poll(async () => (await read(interrupted.id)).status === "blocked", 15_000);
  const held = await read(interrupted.id);
  check("a lost reservation blocks instead of dispatching twice", recovered && held.used === 1 &&
    held.tasks[0].lane_id === "lane_loop_interrupted" && !held.tasks[1].lane_id && held.tasks[0].evidence.includes("interrupted"));
}
