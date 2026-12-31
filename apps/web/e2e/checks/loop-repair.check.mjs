// A failed independent review can launch one repair and a fresh reviewer, never an unbounded cycle.
import { join } from "node:path";
import { existsSync, readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { frontierFixture: true, projects: 2, threads: 2, messages: 0, opensPages: false };

export default async function ({ sandbox, chrome, check }) {
  const {api, home, base} = sandbox;
  const {project, dir, threads} = sandbox.projects[1];
  const path = "/api/loops/" + project.id;
  const get = async id => (await api("GET",path)).loops.find(b=>b.id===id);
  const act = (id,action,details={}) => api("POST", path+"/"+id, {action,...details});
  const make = async (goal, budget=4) => (await api("POST",path,{
    goal, parallel:1,budget,provider_id:"mock",interval_minutes:0,tasks:[{title:"Check missing proof"}],
  })).loop.id;
  const until = (id,predicate) => poll(async()=>predicate(await get(id)),35000);
  const goal="Check files [[say Missing proof.\nVERDICT: FIX]]";
  const first=await make(goal);
  await act(first,"repair_read");
  await act(first,"start");
  const ended=await until(first,b=>b.status==="blocked");
  const no=await get(first);
  check("a failed verdict automatically starts one repair then a different reviewer",ended &&
    no.tasks[1].repair && no.tasks[1].status==="done" && no.tasks[2].attempts===2 && no.used===4 &&
    new Set(no.events.filter(e=>e.lane_id).map(e=>e.lane_id)).size===4, [no.status,no.used,no.tasks.map(t=>t.status)]);
  let refused=false;
  try {await act(first,"repair_copy");} catch(e){refused=String(e).includes("400");}
  check("a second failure cannot launch an endless chain",refused && (await get(first)).used===4);
  const owner=await make("Check account [[say Needs confirmation.\nOWNER REQUIRED\nVERDICT: FIX]]");
  await act(owner,"repair_copy");
  await act(owner,"start");
  check("an owner-only blocker never starts a builder",await until(owner,b=>b.status==="blocked" && b.used===2 && !b.tasks.some(t=>t.repair)));
  const id=await make(goal);
  await act(id,"start");
  await until(id,b=>b.status==="blocked");
  // Give the sandbox a linked source like a handoff made in the desktop app.
  const db=new DatabaseSync(join(home,"nb-code.sqlite"), { timeout: 15_000 });
  try {
    db.prepare("UPDATE project_loops SET body=json_set(body,'$.sources',json(?)),revision=revision+1 WHERE id=?").run(JSON.stringify([{id:threads[0].id,title:"Lead"}]),id);
  } finally {db.close();}
  const caller=threads[1].id;
  const client=connect(daemon(),["mcp-stdio"],{ HOME:home, NB_CODE_HOME:home, NB_CODE_INTERNAL_URL:base, NB_CODE_THREAD_ID:caller });
  try {
    const decide=async answer=>{
      const assignment='Repair the missing file [[tool write_file {"path":"proof.txt","content":"isolated proof"}]]';
      const pending=client.call("nb_thread_manage",{action:"repair_loops",repairs:[{project_id:project.id,loop_id:id,mode:"copy",assignment}]});
      let input;
      if (!await poll(async()=>input=(await api("GET",`/api/threads/${caller}/state`)).active_run?.pending_input,10000))
        throw new Error("No confirmation: "+(await pending).text.slice(0,180));
      check("the question states the repair and verification scope",input.question.includes("git diff --check") && input.question.includes("Repair the missing file"));
      await api("POST",`/api/threads/${caller}/input`,{answer,request_id:input.request_id});
      return pending;
    };
    check("a declined proposal starts no work",(await decide("Cancel")).failed && (await get(id)).used===2);
    const result=await decide("Start repairs");
    check("the approved proposal keeps the same board",!result.failed && result.data?.loops[0].id===id,result.text);
    const ready=await until(id,b=>b.tasks[1].status==="review" || (b.status==="blocked" && b.used===3));
    const board=await get(id);
    const task=board.tasks[1];
    check("the repair waits in a separate copy and consumes one launch", ready && task.status==="review" &&
      !existsSync(join(dir,"proof.txt")) && board.used===3 && task.repair && !board.tasks[2].lane_id,[task.status,task.evidence]);
    if(task.status==="review"){
      const page=await chrome.page(base);
      await page.goto(`/?project=${project.id}&thread=${caller}`);
      await page.click(`[data-loop-row="${id}"]`);
      check("the board shows the pending change",await page.until("document.querySelector('[data-loops-panel]')?.innerText.includes('Ready to apply')"));
      if(process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS,"repair.jpg"));
      await page.close();
      await act(id,"apply",{task:1,lane_id:task.lane_id});
      check("application unlocks the independent check",readFileSync(join(dir,"proof.txt"),"utf8")==="isolated proof" &&
        await until(id,b=>b.used===4 && !!b.tasks[2].lane_id));
    }
  } finally {client.close();}
}
