// Native Loop threads use the real project timeline, composer, worker attachments and deep links.
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { poll } from "../helpers.mjs";

export const options = { frontierFixture: true, projects: 1, threads: 1, messages: 0, opensPages: false };
export default async function ({ sandbox, chrome, check }) {
  const { api, base, home } = sandbox;
  const [{ project, threads: [original] }] = sandbox.projects;
  const path = "/api/loops/" + project.id;
  const {loop} = await api("POST", path, {
    goal:"Verify the first playable hour", tasks:[{title:"Read the playtest report"}, {title:"Check the opening route",depends_on:[0]}],
    parallel:2, budget:6, interval_minutes:0, provider_id:"mock",
  });
  const id="thr_"+loop.id;
  const state = () => api("GET", `/api/threads/${id}/state`);
  const address = `/?project=${project.id}&thread=${id}`;
  const read = async () => (await api("GET",path)).loops.find(row=>row.id===loop.id);
  const checkThread = async () => {
    const current = await state();
    return current.thread.id === id && current.thread.project_id === project.id &&
      current.timeline.filter(m=>JSON.parse(m.metadata_json).kind==="loop_update").length===1;
  };
  check("saving a loop creates its own thread with one initial progress entry",await checkThread());
  // Simulate a previous version's saved board with no conversation.
  const db = new DatabaseSync(join(home,"nb-code.sqlite"), { timeout: 15_000 });
  try {
    db.exec("PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON");
    db.prepare("DELETE FROM timeline_items WHERE thread_id=?").run(id);
    db.prepare("DELETE FROM threads WHERE id=?").run(id);
  } finally { db.close(); }
  await sandbox.restart("SIGTERM");
  check("existing boards gain a conversation with the same identity and no launch",await checkThread() && (await read()).used===0);
  await sandbox.restart("SIGTERM");
  check("restarting cannot duplicate progress or launch the plan",await checkThread() && (await read()).used===0);
  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${original.id}`);
  await page.click(`[data-loop-row="${loop.id}"]`);
  const isOpen=`location.search.includes("${id}") && document.querySelector('[data-loop-thread="${loop.id}"]') && document.querySelector('[data-timeline-scroll]') && document.querySelector('.nb-composer-input') && !document.querySelector('[role="dialog"]')`;
  check("selecting a loop uses the conversation with no dialog",await page.until(isOpen));
  check("one sidebar entry per Loop",await page.until(`document.querySelectorAll('[data-thread-id="${id}"]').length === 1 && document.querySelectorAll('[data-loop-row="${loop.id}"]').length === 1`));
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS,"native-loop.jpg"));
  check("the conversation opens first with a compact event", await page.until(
    `document.querySelector('[data-toggle-loop]')?.getAttribute('aria-expanded') === 'false' &&
      document.querySelector('[data-loop-event]')?.innerText.includes('Plan saved')`));
  await page.click("[data-loop-event]");
  check("a timeline update opens its board", await page.until(
    `document.querySelector('[data-toggle-loop]').getAttribute('aria-expanded') === 'true'`));
  await page.click("[data-toggle-loop]");
  check("the timeline remains usable with tasks collapsed",await page.until("document.querySelector('[data-toggle-loop]').getAttribute('aria-expanded')==='false' && document.querySelector('[data-timeline-scroll]').innerText.includes('Plan saved')"));
  check("progress remains visible while chatting", await page.ev(
    `document.querySelector('[data-loop-thread] [role="progressbar"]').getBoundingClientRect().height > 0`));
  await api("PATCH", `/api/threads/${id}`, {provider_id:"mock", model:"mock-1"});
  await page.goto(address);
  check("a direct link restores the native conversation",await page.until(isOpen));
  await page.click(".nb-composer-input");
  await page.type("What is the current status? [[say The loop is paused.]]");
  await page.key("Enter");
  const reply = await poll(async () => (await state()).timeline.some(m=>m.role==="assistant" && m.content.includes("The loop is paused.")),20000);
  check("chat works independently without dispatching the paused plan",reply && (await read()).used===0);
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "chat.jpg"));
  const denied = await fetch(base + "/api/threads/" + id, {
    method:"DELETE", headers:{"x-nb-key":sandbox.key},
  });
  check("a thread deletion cannot orphan its Loop", denied.status===409 && (await read()).used===0, denied.status);
  await page.click("[data-loop-start]");
  check("the thread owns its workers",await poll(async () => {
    const t = await read();
    if (!t.tasks[0].lane_id) return false;
    const {lane}=await api("GET",`/api/projects/${project.id}/lanes/${t.tasks[0].lane_id}/timeline`);
    return lane?.parent_thread_id===id;
  },15000));
  await page.goto(address);
  check("the same chat keeps messages and progress across navigation",await page.until(isOpen+" && document.querySelector('[data-timeline-scroll]').innerText.includes('The loop is paused.')"));
  await api("POST", `/api/threads/${id}/stop`, {});
  const paused = await read();
  check("Stop in the conversation stops new dispatch",paused.status==="paused", paused.status);
  check("no page errors",!page.errors.length,page.errors);
  await page.close();
}
