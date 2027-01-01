// The person, in the source chat, reviews a batch before any project gains a board.
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { frontierFixture: true, projects: 2, threads: 3, messages: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const { projects, home, base, api } = sandbox;
  const [a,b] = projects;
  const caller = a.threads[2].id;
  const client = connect(daemon(), ["mcp-stdio"], {
    HOME: home, NB_CODE_HOME: home, NB_CODE_INTERNAL_URL: base, NB_CODE_THREAD_ID: caller,
  });
  const boards = async p => (await api("GET", "/api/loops/" + p.project.id)).loops;
  const plan = (p, names) => ({
    thread_ids: names.map(i => p.threads[i].id), goal: "Review " + p.project.title,
    interval_minutes: p === b ? 1440 : 0, budget: 4, tasks: [{title:"Find any unfinished work"}],
  });
  const ask = (...loop_plans) => client.call("nb_thread_manage", { action:"propose_loops", loop_plans });
  async function decide(pending, answer) {
    let prompt;
    const raised = await poll(async () => (prompt = (await api("GET", `/api/threads/${caller}/state`)).active_run?.pending_input), 12_000);
    if (!raised) throw new Error("No review prompt: " + (await pending).text.slice(0,220));
    check("the question names the sources and scope", prompt.question.includes("Lead") &&
      prompt.question.includes("Find any unfinished work") && prompt.options.includes("Cancel"));
    await api("POST", `/api/threads/${caller}/input`, { request_id: prompt.request_id, answer });
    return pending;
  }
  try {
    for (const p of [a,b]) for (const t of p.threads.slice(0,2)) {
      await api("PATCH", "/api/threads/" + t.id, {title:"Lead " + t.title, mode:"lead"});
    }
    const plans=[plan(a,[0,1]),plan(b,[0,2])];
    const {thread: child} = await api("POST", `/api/projects/${a.project.id}/threads`, {title:"Existing worker",mode:"build",led_by:a.threads[0].id});
    const nested = await ask({...plans[0],thread_ids:[child.id]});
    check("a subordinate worker cannot be adopted as a top-level plan",nested.failed && nested.text.includes("top-level"),nested.text);
    const edit = await ask({...plans[0],tasks:[{title:"Write",command:"echo no"}]});
    check("a proposed loop cannot contain a command", edit.failed, edit.text);
    const mixed = await ask({...plans[0],thread_ids:[a.threads[0].id,b.threads[0].id]});
    check("one board cannot mix projects", mixed.failed, mixed.text);
    const cancelled=await decide(ask(...plans),"Cancel");
    check("declining leaves both projects untouched",cancelled.failed && !(await boards(a)).length && !(await boards(b)).length);
    const saved=await decide(ask(...plans),"Save paused");
    check("approval links only those source threads", !saved.failed && saved.data?.loops.length===2, saved.text);
    await sandbox.restart("SIGTERM");
    const [first]=await boards(a), [second]=await boards(b);
    check("linked boards survive restart without a launch", first?.sources.length === 2 && second?.sources.length === 2 && second.sources[1].id === b.threads[2].id && [first,second].every(x=>!x.used && x.status==="paused"));
    const repeated=await decide(ask(plan(b,[1]),plans[0]),"Start read-only loops");
    check("a duplicate in the second project rolls back the entire batch",repeated.failed && (await boards(b)).length===1 && !(await boards(a))[0].used);
    const page=await chrome.page(base);
    await page.goto(`/?project=${a.project.id}&thread=${a.threads[0].id}`);
    const opensLoops=async()=>{ await page.until("document.querySelector('[data-lead-loops]')"); await page.click("[data-lead-loops]"); }; // It comes with the chat.
    await opensLoops();
    check("the board links back to both leads", await page.until("document.querySelectorAll('[data-loop-source]').length===2"));
    await page.click(`[data-loop-source="${a.threads[1].id}"]`);
    check("a source opens the original chat",await page.until(`location.search.includes("${a.threads[1].id}")`));
    await opensLoops();
    check("either master can find its board", await page.until("document.querySelectorAll('[data-loop-source]').length===2"));
    await page.close();
    const launched = await decide(ask(plan(b,[1])), "Start read-only loops");
    check("explicit permission starts only the requested board", !launched.failed && launched.data.loops[0].status === "running" &&
      (await boards(b)).find(l => l.id === second.id).used === 0);
    await api("POST", `/api/loops/${b.project.id}/${launched.data.loops[0].id}`, {action:"stop"});
  } finally { client.close(); }
}
