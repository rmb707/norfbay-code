// A local provider is available in this sandbox. Neither a missing subscription
// nor a second attempt may send the assignment to it.
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, check }) {
  const { api, model, projects } = sandbox;
  const path = "/api/loops/" + projects[0].project.id;
  const { loop } = await api("POST", path, {
    goal:"Look for a release receipt", tasks:[{title:"Check the latest receipt"}],
    parallel:1, budget:3, interval_minutes:0, provider_id:"mock",
  });
  const board = async () => (await api("GET",path)).loops.find(b => b.id === loop.id);
  for (const action of ["start", "retry"]) {
    await api("POST", path + "/" + loop.id, {action, task:0});
    await poll(async () => (await board()).status === "blocked", 10000);
    const state = await board();
    check(action + " refuses a local provider before model invocation", state.status === "blocked" &&
      state.tasks[0].evidence.includes("frontier") && state.used === 0 &&
      state.tasks.every(t => !t.lane_id) && model.requests.length === 0, [state.tasks[0].evidence, state.used, model.requests.length]);
  }
}
