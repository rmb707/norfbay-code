// A loop owns its reservations, while the person owns the decision to apply a checked copy.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { frontierFixture: true, projects: 2, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, check }) {
  const { api } = sandbox;
  const { project, dir } = sandbox.projects[1];
  const path = "/api/loops/" + project.id;
  const task = (title, command = "") => ({ title, command });
  const draft = {
    goal: "Prove that the sample task works. [[say I verified the task.\nVERDICT: PASS]]",
    tasks: [task("Check the code")], parallel: 1, budget: 5, interval_minutes: 0, provider_id: "mock",
  };
  const read = async (id) => (await api("GET", path)).loops.find(l => l.id === id);
  const act = (id, action, extra = {}) => api("POST", path + "/" + id, { action, ...extra });
  const run = async (tasks) => {
    const {loop} = await api("POST", path, { ...draft, tasks });
    await act(loop.id, "start");
    return loop.id;
  };
  const writes = (file) => `[[tool write_file ${JSON.stringify({path:file, content:"from an isolated agent"})}]]`;
  const id = await run([task(writes("proof.txt"), "test -f proof.txt")]);
  await poll(async () => (await read(id)).status === "blocked", 40_000);
  const board = await read(id);
  const work = board.tasks[0];
  check("a verified change waits for the person", work.status === "review" && work.files.includes("proof.txt") &&
    !existsSync(join(dir, "proof.txt")) && !board.tasks[1].lane_id, [work.status, work.files, work.evidence]);
  if (work.status === "review") {
    let refused = false;
    try { await act(id, "apply", { task: 0, lane_id: "wrong" }); } catch (e) { refused = String(e).includes("400"); }
    check("a stale approval cannot apply a different change", refused && !existsSync(join(dir,"proof.txt")));
    const lane = (await api("GET", `/api/projects/${project.id}/lanes/${work.lane_id}/timeline`)).lane;
    const proof = join(lane.worktree_path, "proof.txt");
    const original = readFileSync(proof);
    writeFileSync(proof, "an edit after review");
    let changed = false;
    try { await act(id, "apply", { task: 0, lane_id: work.lane_id }); } catch (e) { changed = String(e).includes("copy changed"); }
    check("the approved snapshot excludes later edits", changed && !existsSync(join(dir, "proof.txt")));
    writeFileSync(proof, original);
    await act(id, "apply", { task: 0, lane_id: work.lane_id });
    check("the approved change reaches the project",readFileSync(join(dir,"proof.txt"),"utf8").includes("from an isolated agent"));
  }
  const failing = await run([task("Check a missing file", "test -f never-present.txt")]);
  await poll(async () => (await read(failing)).status === "blocked", 40_000);
  const result = await read(failing);
  check("a failed command cannot unlock the final review", result.tasks[0].status === "blocked" && !result.tasks[1].lane_id, result.tasks[0].evidence);
  const stopped = await run([task("Wait [[wait 20]]"),task("Do not start this")]);
  await poll(async () => (await read(stopped)).tasks[0].worker, 15_000);
  await act(stopped, "stop");
  check("stop cancels a running worker", await poll(async () => (await read(stopped)).tasks[0].status === "blocked", 15_000));
  const end = await read(stopped);
  check("stop prevents queued tasks from starting", end.status === "stopped" && end.used === 1 && !end.tasks[1].lane_id, end.status);
}
