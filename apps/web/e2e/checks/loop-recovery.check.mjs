// Reproduce the old preview's cached stop notice in an isolated sandbox only.
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { frontierFixture: true, projects: 1, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, check }) {
  const { api, home } = sandbox;
  const [{project, threads}] = sandbox.projects;
  const path = "/api/loops/" + project.id;
  const notice = "_Agent stopped here, because this step was not allowed or did not work._";
  const board = async id => (await api("GET", path)).loops.find(b => b.id === id);
  const run = async goal => {
    const {loop} = await api("POST", path, {
      goal, tasks:[{ title:"Inspect the project" }], parallel:1, budget:3, interval_minutes:0, provider_id:"mock",
    });
    await api("POST", path + "/" + loop.id, {action:"start"});
    await poll(async () => (await board(loop.id)).status === "blocked", 30000);
    return board(loop.id);
  };
  const failed = await run("Review the project [[say " + notice + "]]");
  check("a stop message blocks the task and never starts a reviewer", failed.tasks[0].status === "blocked" &&
    !failed.tasks[1].lane_id && failed.used === 1, failed.tasks.map(t => [t.status, t.evidence]));
  const original = await run("Check all evidence [[say Dated worker observation.\nVERDICT: FIX]]");
  const [worker, reviewer] = original.tasks;
  check("the reviewer found the gap", worker.status === "done" && reviewer.status === "blocked" && original.used === 2);
  const db = new DatabaseSync(join(home, "nb-code.sqlite"), { timeout: 15_000 });
  try {
    db.exec("PRAGMA busy_timeout=5000");
    original.sources = [{id: threads[0].id, title:threads[0].title}];
    original.tasks[0].checked_at="2020-01-01T00:00:00Z";
    original.tasks[0].evidence=notice;
    db.prepare("UPDATE project_loops SET body=?, revision=revision+1 WHERE id=?").run(JSON.stringify(original),original.id);
  } finally { db.close(); }
  await sandbox.restart("SIGTERM");
  await poll(async () => {
    const b = await board(original.id);
    return b.used === 3 && b.status === "blocked";
  },20000);
  const fixed = await board(original.id);
  check("a fresh reviewer gets the restored worker report", fixed.tasks[0].lane_id === worker.lane_id &&
    fixed.tasks[0].evidence.includes("Dated worker observation.") && fixed.tasks[1].lane_id !== reviewer.lane_id &&
    fixed.tasks[1].status === "blocked" && fixed.used === 3, fixed.tasks.map(t=>[t.status,t.evidence]));
  await sandbox.restart("SIGTERM");
  await poll(async () => (await api("GET",path)).loops.length===2);
  const again = await board(original.id);
  check("restarts cannot extend the launch budget", again.used === 3 && again.tasks[1].lane_id === fixed.tasks[1].lane_id);
}
