// The only scripted part is model output. The daemon owns assignments, copies, review and capacity.
import { existsSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 2, threads: 0, messages: 0 };
export default async function ({ sandbox, chrome, check }) {
  const { project, dir } = sandbox.projects[1];
  const root = `/api/projects/${project.id}`;
  const api = sandbox.api;
  const snapshot = async () => (await api("GET", root + "/swarm")).mission;
  const task = async () => (await snapshot()).tasks.find(t => t.title === "Connect the first client");
  await api("PATCH", root, { default_provider: "mock", default_model: "mock-1", default_effort: "medium", autonomy_policy: "full_bypass" });
  const { thread } = await api("POST", root + "/master/enable", {});
  await api("POST", root + "/swarm/mission", { action: "start", revision: 0, capacity: 1, vision: "Keep both clients on the same shared configuration.", milestone: "Connect both clients", acceptance: "Both client files contain the shared setting." });
  const add = async (title, depends_on = []) => (await api("POST", root + "/swarm/tools/nb_swarm_claim", {
    args: { action: "create_subtask", title, verify_cmd: "Check the client file", depends_on },
  })).subtask;
  const first = await add("Connect the first client");
  const second = await add("Connect the second client", [first.id]);
  let reviews = 0;
  const write = (content, path = "client.txt", previous) => {
    const expected_sha256 = previous && createHash("sha256").update(previous).digest("hex");
    return `[[tool write_file ${JSON.stringify({ path, content, expected_sha256 })}]] [[then Wrote the client file.]]`;
  };
  sandbox.model.script.reply = (prompt, messages) => {
    if (prompt.includes("<evidence>")) return prompt;
    if (prompt.startsWith("[The task another agent was given]")) {
      return prompt.includes("+local") ? "[[say Confirmed the local-only value.\nVERDICT: PASS]]" : "[[say No other issue.\nVERDICT: PASS]]";
    }
    if (prompt.includes("Independently inspect the actual changes")) {
      if (messages.at(-1).role !== "tool") reviews++;
      return prompt.includes("+shared") ? "[[say The file uses the shared setting.\nVERDICT: PASS]]"
        : "[[say Use the shared setting.\nVERDICT: FIX]]";
    }
    if (prompt.includes("Fix the independent review findings")) return write("shared", "client.txt", "local");
    if (prompt.includes("Implement only task")) return prompt.includes(second.id) ? write("shared", "second.txt") : write("local");
    if (/swt_[a-f0-9]+ integrate lane_/.test(prompt) && !prompt.match(/Landed record swl_/)) return "[[wait 1]] [[say Verify the candidate and integrate.]]";
    const landed = prompt.match(/Landed record (swl_[a-f0-9]+)/);
    if (landed) {
      const next = prompt.includes(second.id + " integrate") ? second : first;
      const file = next === first ? "client.txt" : "second.txt";
      if (existsSync(join(dir, file)) && readFileSync(join(dir, file), "utf8").trim() === "shared") {
        const proof = { id: landed[1], task_id: next.id, verdict: "confirmed", passed_check: "Check the client file", reason: file + " contains shared in the integrated checkout" };
        return `[[wait 1]] [[tool nb_swarm_review ${JSON.stringify(proof)}]] [[then Checked the integrated file.]]`;
      }
    }
    if (prompt.includes("2/2 verified") && ["client.txt", "second.txt"].every(name =>
      existsSync(join(dir, name)) && readFileSync(join(dir, name), "utf8").trim() === "shared")) {
      return "[[say All tests pass. Both client files contain shared on the integration branch.]]";
    }
    return "[[say Check the current assignment.]]";
  };
  const page = await chrome.page(sandbox.base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  await page.until("document.querySelector('.nb-project-tabs button:last-child')");
  await page.click(".nb-project-tabs button:last-child");
  await page.until("document.querySelector('.nb-mission .launch .primary')");
  await page.click(".nb-mission .launch .primary");
  const seen = await poll(async () => (await task()).worker?.startsWith("lane_"), 20000);
  check("Work on this assigns the first ready task", !!seen, JSON.stringify(await task()));
  const worker = (await task()).worker;
  check("dependency does not start with its prerequisite", (await snapshot()).tasks.some(t => t.stage === "waiting" && !t.worker));
  const finished = await poll(async () => (await task()).stage === "integrate", 35000);
  const returned = await task();
  check("one slot carries a review, a correction and a second review", finished && returned.review_round === 2, JSON.stringify(returned));
  check("the same worker made the correction", returned.worker === worker && returned.reviewer !== worker);
  check("a review pass alone never completes a task", (await snapshot()).done === 0 && (await snapshot()).used === 1);
  await page.click(".nb-project-tabs button:last-child");
  check("the tracker shows the review result", await page.until("document.querySelector('.nb-mission .work')?.innerText.includes('Review passed')"));
  if (process.env.PROJECT_WORK_CAPTURE) await page.shot(process.env.PROJECT_WORK_CAPTURE);
  const progressed = await poll(async () => {
    const m = await snapshot();
    return m.tasks.find(t => t.id === first.id).stage === "done" && !!m.tasks.find(t => t.id === second.id).worker;
  }, 30000);
  check("the next assignment starts only after verification", progressed);
  if (!progressed) throw new Error(JSON.stringify({ goal: (await api("GET", "/api/threads/" + thread.id + "/state")).goal, tasks: (await snapshot()).tasks }));
  check("both changes reached the project and were checked", await poll(async () => (await snapshot()).done === 2, 30000), JSON.stringify(await snapshot()).slice(-1200));
  const complete = await snapshot();


  check("new work used the same project chat and independent reviewers", reviews === 3 && complete.tasks.every(t => t.worker !== t.reviewer && t.commit_sha && t.evidence));
  check("the owner still decides final acceptance", complete.used === 0 && !complete.accepted);
  for (const file of ["client.txt", "second.txt"]) check(file + " on main has the reviewed change", existsSync(join(dir, file)) && readFileSync(join(dir, file), "utf8").trim() === "shared");
  check("the same goal reaches the integrated result", await poll(async () => (await api("GET", "/api/threads/" + thread.id + "/state")).goal?.status === "met", 10000));
  check("a completed run offers acceptance instead of a duplicate start", await page.until("document.querySelector('.nb-mission .launch')?.innerText.includes('Record acceptance') && document.querySelector('.nb-mission .numbers')?.textContent.includes('2 of 2 verified')"));

  await page.click(".nb-mission .work summary");
  check("the review stays accessible from the completed task", await page.until("document.querySelector('.nb-mission details[open]')?.innerText.includes('View review')"));
  if (process.env.PROJECT_DONE_CAPTURE) await page.shot(process.env.PROJECT_DONE_CAPTURE);
  await page.click(".nb-mission .launch .primary");
  check("record acceptance opens the result field", await page.ev("document.activeElement.name==='proof'"));
  await page.click(".nb-mission details[open] button:nth-of-type(2)");
  check("the review opens in the agents panel", await page.until("document.querySelector('[data-agents-panel]')"));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
  await page.close();
}
