// A new conversation can open the same mission, even at phone width.
import { execFileSync } from "node:child_process";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 2, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { project, threads, dir } = sandbox.projects[0];
  const root = `/api/projects/${project.id}`;
  const { thread } = await sandbox.api("POST", `${root}/master/enable`, {});
  const open = async (page, id) => {
    await page.goto(`/?project=${project.id}&thread=${id}`);
    for (const label of ["Board|Focus", "Mission Control"]) {
      const button = `[...document.querySelectorAll("button")].find((b) => /^(${label})$/.test(b.textContent.trim()))`;
      if (!await page.until(button, 10000)) throw new Error("Missing " + label);
      await page.ev(`${button}.click()`);
    }
    check("Mission Control opens on the shared board", await page.until("document.querySelector('.nb-mission')"));
  };
  const desktop = await chrome.page(sandbox.base, "desktop");
  await open(desktop, thread.id);
  await desktop.click(".nb-mission summary");
  const fill = async (name, text) => {
    await desktop.click(`.nb-mission [name="${name}"]`);
    await desktop.type(text);
  };
  await fill("vision", "Two people can play together from their first sign-in.");
  await fill("milestone", "Meet in the first town");
  await fill("acceptance", "Join from two accounts and verify both players can see one another.");
  await desktop.click(".nb-mission button");
  check("owner sets the milestone", await desktop.until("document.querySelector('.nb-mission [name=title]')"));
  await fill("title", "Connect the second player from another account in the same town");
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
  await desktop.ev("document.querySelector('.nb-mission').scrollIntoView({block:'center'})");
  if (process.env.MISSION_CAPTURE) await desktop.shot(process.env.MISSION_CAPTURE);
  await sandbox.api("POST", `${root}/master`, { thread_id: threads[1].id });
  const phone = await chrome.page(sandbox.base, "phone");
  await open(phone, threads[1].id);
  check("fresh master sees the same task", await phone.until(queued));
  check("board fits a narrow display", await phone.ev("document.querySelector('.nb-mission').scrollWidth <= document.querySelector('.nb-mission').clientWidth + 1"));
  check("no page errors", !desktop.errors.length && !phone.errors.length, [...desktop.errors, ...phone.errors].join("; "));
  await phone.click(".nb-mission .work summary");
  await phone.click(".nb-mission .work button");
  check("assigning a worker occupies a slot", await phone.until("document.querySelector('.nb-mission .numbers')?.textContent.includes('1 of 4 slots in use')", 15000));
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
  await tool("claim", threads[1].id, { action: "update_subtask", status: "done", task_id, landed_id: landed.id });
  check("the reviewed commit releases capacity", await phone.until("document.querySelector('.nb-mission [name=proof]') && document.querySelector('.nb-mission .numbers').textContent.includes('0 of 4 slots')"));
  await phone.click(".nb-mission [name=proof]");
  await phone.type("Scripted acceptance result");
  await phone.click(".nb-mission form:has([name=proof]) button");
  check("only acceptance finishes the milestone", await phone.until("document.querySelector('.nb-mission p.done')?.textContent.includes('Scripted acceptance result')"));
  check("no errors after assignment and acceptance", phone.errors.length === 0, phone.errors.join("; "));
  await phone.close();
  await desktop.close();
}
