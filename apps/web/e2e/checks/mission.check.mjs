// A new conversation can open the same mission, even at phone width.
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const root = `/api/projects/${project.id}`;
  const { thread } = await sandbox.api("POST", `${root}/master/enable`, {});
  const open = async (page, id) => {
    await page.goto(`/?project=${project.id}&thread=${id}`);
    check("project opens in chat", await page.until("document.querySelector('.nb-project-tabs [aria-selected=true]')?.textContent==='Chat'"));
    await page.click(".nb-project-tabs button:last-child");
    check("Vision & Tracker opens directly", await page.until("document.querySelector('.nb-mission')"));
  };
  const desktop = await chrome.page(sandbox.base, "desktop");
  await open(desktop, thread.id);
  await desktop.key("ArrowLeft");
  check("keyboard returns to the same chat", await desktop.until("document.querySelector('.nb-project-tabs [aria-selected=true]').textContent==='Chat'"));
  await desktop.click("[data-composer-shell] textarea");
  await desktop.type("Keep the evacuation sequence");
  await desktop.click(".nb-project-tabs button:last-child");
  const fill = async (name, text) => {
    await desktop.click(`.nb-mission [name="${name}"]`);
    await desktop.type(text);
  };
  const longVision = "A place to explore. ".repeat(48) + "Preserve this ending.";
  await fill("vision", longVision);
  const visionInput = "document.querySelector('.nb-mission [name=vision]')";
  check("an oversized paste stays intact", await desktop.ev(`${visionInput}.value`) === longVision);
  check("the length warning prevents a partial save", await desktop.ev(`!${visionInput}.validity.valid && document.querySelector('.nb-mission [role=alert]')?.textContent.includes("600")`));
  await fill("milestone", "The first hour together");
  await fill("acceptance", "Start two new pilots in different towns. Cover the third town on the next pairing.");
  await desktop.click(".nb-mission button");
  check("saving an oversized draft keeps every character and creates no mission",
    await desktop.ev(`${visionInput}.value`) === longVision && !(await sandbox.api("GET", `${root}/swarm`)).mission);
  await desktop.ev(`${visionInput}.select()`);
  const boundary = "🌍".repeat(600);
  await desktop.type(boundary);
  check("the field accepts exactly 600 Unicode characters", await desktop.ev(`${visionInput}.value`) === boundary && await desktop.ev(`${visionInput}.validity.valid && !document.querySelector('.nb-mission [role=alert]')`));
  await desktop.ev(`${visionInput}.select()`);
  await desktop.type("Two strangers log in, make a person each, take a name, experience the evacuation and begin in different towns.");
  await desktop.click(".nb-mission button");
  check("owner sets the milestone", await desktop.until("document.querySelector('.nb-mission [name=title]')"));
  await desktop.click(".nb-mission .add-task summary");
  await fill("title", "Connect the second player from another account in a different town");
  await fill("check", "Join the shared session from a fresh account");
  await desktop.click(".nb-mission form button");
  const queued = "document.querySelector('.nb-mission .work')?.innerText.includes('Connect the second player')";
  check("a task enters the project queue", await desktop.until(queued));
  const { mission } = await sandbox.api("GET", `${root}/swarm`);
  try {
    await sandbox.api("PATCH", `${root}/swarm/subtasks/${mission.tasks[0].id}`, { status: "done" });
    check("cannot mark a task done without evidence", false);
  } catch (e) {
    check("cannot mark a task done without evidence", String(e).includes("409") && String(e).includes("evidence"), String(e));
  }
  await desktop.click(".nb-mission .work summary");
  await desktop.ev("document.querySelector('.nb-mission').closest('[role=tabpanel]').scrollTop=0");
  if (process.env.MISSION_CAPTURE) await desktop.shot(process.env.MISSION_CAPTURE);
  await desktop.click(".nb-mission .launch .primary");
  check("work starts in the project chat", await desktop.until("document.querySelector('[data-goal-line]')?.innerText.includes('Prepare milestone')"));
  check("switching tabs kept the draft", await desktop.ev("document.querySelector('[data-composer-shell] textarea').value === 'Keep the evacuation sequence'"));
  await desktop.click("[aria-label='Pause the goal']");
  check("the same goal can be paused", await desktop.until("document.querySelector('[data-goal-line]')?.dataset.goalLine==='paused'"));
  await sandbox.api("POST", `${root}/master`, { thread_id: threads[1].id });
  const phone = await chrome.page(sandbox.base, "phone");
  await open(phone, threads[1].id);
  check("fresh master sees the same task", await phone.until(queued));
  check("board fits a narrow display", await phone.ev("document.querySelector('.nb-mission').scrollWidth <= document.querySelector('.nb-mission').clientWidth + 1"));
  check("no page errors", !desktop.errors.length && !phone.errors.length, [...desktop.errors, ...phone.errors].join("; "));
  if (process.env.VISION_PHONE) await phone.shot(process.env.VISION_PHONE);
  await phone.click(".nb-mission .work summary");
  await phone.click(".nb-mission .work button");
  check("assigning a worker occupies a slot", await phone.until("document.querySelector('.nb-mission .capacity')?.textContent.includes('1 of 4 slots in use')", 15000));
  const assigned = (await sandbox.api("GET", `${root}/swarm`)).mission.tasks[0];
  check("worker is linked by task ID", assigned.id === mission.tasks[0].id && assigned.worker?.startsWith("thr_"));
  const snapshot = async () => (await sandbox.api("GET", `${root}/swarm`)).mission;
  check("the slot stays occupied after the worker returns", await poll(async () => {
    const now = await snapshot();
    return now.used === 1 && now.tasks[0].stage === "review";
  }, 20000));
  // Exercise the actual Git and board paths in the disposable sandbox. Only the test reports are scripted.
  const tool = (name, threadId, args) => sandbox.api("POST", `${root}/swarm/tools/nb_swarm_${name}`, { thread_id: threadId, args });
  const git = (...args) => execFileSync("git", args, { cwd: dir, encoding: "utf8" }).trim();
  git("add", "notes.txt");
  git("commit", "-qm", "Integrate the sandbox worker's result");
  const commit_sha = git("rev-parse", "HEAD");
  const { landed } = await tool("landed", threads[1].id, { commit_sha, verified: true, summary: "Scripted integration" });
  const task_id = assigned.id;
  await tool("review", threads[0].id, { id: landed.id, task_id, verdict: "confirmed", reason: "Sandbox review" });
  const complete = { action: "update_subtask", status: "done", task_id, landed_id: landed.id };
  await assert.rejects(tool("claim", threads[1].id, complete), /409.*passed_check/);
  check("a code-only review cannot prove the acceptance check", (await snapshot()).done === 0 && (await snapshot()).used === 1);
  await assert.rejects(tool("review", threads[0].id, {
    id: landed.id, task_id, verdict: "confirmed", reason: "Checked notes only", passed_check: "Read notes.txt",
  }), /409.*verify_cmd/);
  await tool("review", threads[0].id, {
    id: landed.id, task_id, verdict: "confirmed", passed_check: assigned.verify_cmd,
    reason: "Scripted acceptance fixture for the assigned two-account check",
  });
  await tool("claim", threads[1].id, complete);
  check("the reviewed commit releases capacity", await phone.until("document.querySelector('.nb-mission [name=proof]') && document.querySelector('.nb-mission .capacity').textContent.includes('0 of 4 slots')"));
  await phone.click(".nb-mission [name=proof]");
  await phone.type("Scripted acceptance result");
  await phone.click(".nb-mission form:has([name=proof]) button");
  check("only acceptance finishes the milestone", await phone.until("document.querySelector('.nb-mission p.done')?.textContent.includes('Scripted acceptance result')"));
  check("no errors after assignment and acceptance", phone.errors.length === 0, phone.errors.join("; "));
  // The project chat stays mounted even when the tracker covers its question cards.
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  try {
    db.prepare("INSERT INTO approvals (id, project_id, thread_id, tool_name, canonical_args_json, call_digest, reason, status, created_at) VALUES (?,?,?,'run_command','{}',?,'Check the project','pending',?)")
      .run("vision_permission", project.id, threads[1].id, "vision_check", new Date().toISOString());
  } finally { db.close(); }
  await phone.goto(`/?project=${project.id}&thread=${threads[1].id}`);
  check("a pending approval marks the Chat tab", await phone.until("document.querySelector('.nb-project-tabs button')?.innerText.includes('Needs you')"));
  await phone.click(".nb-project-tabs button:last-child");
  check("the tracker shows the outstanding decision", await phone.until("document.querySelector('[role=tabpanel]:not([hidden]) [role=status] button')?.innerText === 'Open chat'"));
  await phone.click("[role=tabpanel]:not([hidden]) [role=status] button");
  check("the prompt is accessible in the same chat", await phone.until("document.querySelector('[data-inline-approvals]')?.getBoundingClientRect().height > 0"));
  await phone.close();
  await desktop.close();
}
