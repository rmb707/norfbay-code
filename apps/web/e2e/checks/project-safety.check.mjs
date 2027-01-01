// A goal can plan its own task. A pause and a checkout switch must both survive a worker returning.
import { execFileSync } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 0, messages: 0 };
export default async function ({ sandbox, chrome, check }) {
  const { project, dir } = sandbox.projects[1];
  const api = sandbox.api;
  const root = `/api/projects/${project.id}`;
  const git = (...args) => execFileSync("git", args, { cwd: dir, encoding: "utf8" }).trim();
  const original = git("rev-parse", "main");
  git("switch", "-qc", "another-feature");
  writeFileSync(join(dir, "separate.txt"), "unrelated\n");
  git("add", "separate.txt");
  git("commit", "-qm", "Unrelated change");
  await api("PATCH", root, { default_provider: "mock", default_model: "mock-1", default_effort: "medium", autonomy_policy: "full_bypass" });
  const { thread } = await api("POST", root + "/master/enable", {});
  await api("POST", root + "/swarm/mission", { action: "start", revision: 0, capacity: 1, vision: "A shared world", milestone: "Two clients", acceptance: "Check the file" });
  const snapshot = async () => (await api("GET", root + "/swarm")).mission;
  const goal = async () => (await api("GET", `/api/threads/${thread.id}/state`)).goal;
  let builds = 0;
  sandbox.model.script.reply = (prompt, messages) => {
    if (prompt.includes("<evidence>")) return prompt;
    if (prompt.startsWith("Work towards this goal")) {
      return '[[tool nb_swarm_claim {"action":"create_subtask","title":"Add client","verify_cmd":"Check the client file"}]] [[then The client task is ready.]]';
    }
    if (prompt.includes("Implement only task")) {
      if (messages.at(-1).role !== "tool") builds++;
      return '[[wait 2]] [[tool write_file {"path":"client.txt","content":"shared"}]] [[then Wrote the client file.]]';
    }
    if (prompt.includes("Independently inspect the actual changes") && prompt.includes("+shared")) return "[[say The client file is present.\nVERDICT: PASS]]";
    return "[[say Continue from the tracker.]]";
  };
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const board = ".nb-project-tabs button:last-child";
  await page.until(`document.querySelector('${board}')`);
  await page.click(board);
  await page.until("document.querySelector('.nb-mission .launch .primary')");
  await page.click(".nb-mission .launch .primary");
  check("the chat plans and dispatches without hand-entered tasks", await poll(async () => (await snapshot()).tasks[0]?.stage === "active", 15000));
  await page.click(board);
  const control = ".nb-mission .launch button:nth-of-type(2)";
  await page.until(`document.querySelector('${control}')?.textContent.includes("Pause project")`);
  await page.click(control);
  check("the project pauses from the tracker", await poll(async () => (await goal())?.status === "paused", 5000));
  check("the worker can still return while paused", await poll(async () => (await snapshot()).tasks[0]?.stage === "review", 15000));
  check("pause prevents starting the reviewer", !(await snapshot()).tasks[0]?.reviewer && (await goal()).status === "paused");
  git("switch", "-q", "main");
  await page.click(control);
  check("resuming uses the same worker and obtains a verdict", await poll(async () => (await snapshot()).tasks[0]?.stage === "integrate", 20000) && builds === 1);
  check("the worker base must already be on the integration branch", await poll(async () => {
    const current = await goal();
    return current?.status === "paused" && current.note?.includes("outside the integration branch");
  }, 15000), JSON.stringify(await goal()));
  check("neither unreviewed history nor the candidate entered main", git("rev-parse", "main") === original &&
    !existsSync(join(dir, "separate.txt")) && !existsSync(join(dir, "client.txt")) && (await snapshot()).done === 0);
  await page.close();
}
