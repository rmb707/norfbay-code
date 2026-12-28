// What agents do shows in every window while they do it. The daemon tells each change, so the page doesn't keep asking.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../browser.mjs";

export const options = { projects: 2, threads: 4, messages: 4 };

const NAV = "document.querySelector('[aria-label=\"Projects and threads\"]')";
const WORK = "[[steps 40]] [[say All read.]] Read the parts";

export default async function ({ sandbox, chrome, check }) {
  const { api, projects: [here, there] } = sandbox;
  const [open, near, far] = [here.threads[0], here.threads[1], there.threads[0]];
  // The changes in a folder are shown where one thread works in it.
  const folder = join(sandbox.root, "work", "alone");
  mkdirSync(folder);
  writeFileSync(join(folder, "a.txt"), "one\n");
  for (const args of [["init", "-qb", "main"], ["add", "."], ["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-qm", "init"]]) execFileSync("git", ["-C", folder, ...args]);
  const alone = await api("POST", "/api/projects", { title: "Alone", workspace_root: folder, default_provider: "mock", default_model: "mock-1", master_enabled: false });
  const writes = (await api("POST", `/api/projects/${(alone.project ?? alone).id}/threads`, { title: "Writes", provider_id: "mock", model: "mock-1" })).thread;
  for (const { dir } of [here, there]) for (let n = 1; n <= 40; n++) writeFileSync(join(dir, `part-${n}.txt`), `part ${n}\n`);
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${here.project.id}&thread=${open.id}`);
  await page.until(`${NAV}?.querySelectorAll('[data-project-id]').length === 3`);
  await page.ev(`(${NAV}.querySelectorAll('[data-project-id] [data-nav-toggle][aria-expanded=false]').forEach((fold) => fold.click()), 1)`);
  const row = (id) => `${NAV}.querySelector('[data-thread-id="${id}"]')`;
  await page.until(`${row(far.id)} && ${row(near.id)}`);

  /** What the list on screen says of each thread, and what the daemon says. */
  const onScreen = () => page.ev(`Object.fromEntries([...${NAV}.querySelectorAll('[data-thread-id]')].map((row) => [row.dataset.threadId, [row.dataset.threadStatus, row.innerText]]))`);
  const listed = async () => (await api("GET", "/api/workspace/tree")).nodes.flatMap((node) => node.threads);
  /** Whatever differs. An idle thread has no words. News of a thread that isn't open is up to a second on its way, so it may still
   *  say what the daemon said then. */
  const stale = async () => {
    const said = [];
    let wrong;
    for (let i = 0; i < 30; i++) {
      said.push({ at: Date.now(), threads: await listed() });
      while (Date.now() - said[0].at > 1000) said.shift();
      const rows = await onScreen();
      const fits = (id) => said.some(({ threads }) => threads.some(({ thread, live_status, live_detail }) => {
        const [status, words] = rows[id];
        return thread.id === id && status === live_status && (live_status === "idle" || !live_detail || words.includes(live_detail));
      }));
      wrong = said.at(-1).threads.filter(({ thread }) => rows[thread.id] && !fits(thread.id))
        .map(({ thread, live_status, live_detail }) => [thread.id, live_status, live_detail, rows[thread.id]]);
      if (!wrong.length) return "";
      await sleep(100);
    }
    return wrong;
  };

  // Three helpers in the open thread, and two other threads.
  const helpers = [];
  for (const title of ["One", "Two", "Three"]) {
    helpers.push((await api("POST", `/api/projects/${here.project.id}/lanes`, { role: "scout", title, prompt: WORK, provider_id: "mock", model: "mock-1", parent_thread_id: open.id })).lane.id);
  }
  for (const { id } of [near, far]) await api("POST", `/api/threads/${id}/send`, { content: WORK });
  /** The words below its title. */
  const says = (id) => `${row(id)}?.innerText.split("\\n")[1]`;
  const works = (id) => `(${row(id)}?.dataset.threadStatus === "working" && /part|file/.test(${says(id)}))`;
  check("every thread that works says at what", await page.until([open, near, far].map(({ id }) => works(id)).join(" && "), 15_000), await onScreen());
  await sleep(2500);

  page.requests.length = 0;
  const seen = { [open.id]: new Set(), [near.id]: new Set(), [far.id]: new Set() };
  for (const end = Date.now() + 8000; Date.now() < end; await sleep(100)) {
    const now = await page.ev(`[${Object.keys(seen).map(says)}]`);
    Object.values(seen).forEach((words, i) => words.add(now[i]));
  }
  const asked = (path) => page.requests.filter(({ method, url }) => method === "GET" && url.split("?")[0].endsWith(path)).length;
  const counts = { tree: asked("/workspace/tree"), status: asked("/api/status"), state: asked("/state") };
  check("each step shows as it is taken", seen[near.id].size >= 5 && seen[far.id].size >= 5, Object.values(seen).map((words) => [...words]));
  // One of each may come from the refresh that runs every 30 seconds.
  check("without loading the list, the status or the thread again", Object.values(counts).every((count) => count <= 1), counts);
  check("and the list says what the daemon says", !(await stale()), await stale());

  // A thread that another window or an agent starts.
  const made = await api("POST", `/api/projects/${there.project.id}/threads`, { title: "Started elsewhere", provider_id: "mock", model: "mock-1" });
  const elsewhere = (made.thread ?? made).id;
  await api("POST", `/api/threads/${elsewhere}/send`, { content: "[[steps 6]] [[say Done.]] Read" });
  check("a thread that is started elsewhere appears, and says what it does", await page.until(works(elsewhere), 5000), await onScreen());
  check("and that it ended", await page.until(`${row(elsewhere)}?.dataset.threadStatus === "done"`, 15_000));

  await api("POST", `/api/threads/${near.id}/stop`, {});
  check("a thread that is stopped elsewhere shows that", await page.until(`${row(near.id)}.dataset.threadStatus === "idle"`, 5000), await onScreen());

  await api("POST", `/api/projects/${here.project.id}/lanes/${helpers[0]}/cancel`);
  check("the label of a thread goes on with the helpers that are left", !(await stale()), await stale());
  for (const id of helpers.slice(1)) await api("POST", `/api/projects/${here.project.id}/lanes/${id}/cancel`);
  check("and goes with the last one", await page.until(`${row(open.id)}.dataset.threadStatus === "idle"`, 5000), await onScreen());

  await api("POST", `/api/threads/${writes.id}/send`, { content: '[[tool write_file {"path":"b.txt","content":"one\\ntwo\\nthree\\n"}]] [[then Written.]]' });
  check("lines that an agent adds are counted", await page.until(`${row(writes.id)}?.innerText.includes("+3")`, 10_000), await onScreen());

  await api("PUT", `/api/projects/${there.project.id}/title`, { title: "Renamed elsewhere" });
  check("a project that is renamed elsewhere has its new name here", await page.until(`${NAV}.innerText.includes("Renamed elsewhere")`, 5000));

  const wanted = api("POST", "/api/secrets/prompts", { service: "test-key", label: "Deploy key", env_var: "DEPLOY_KEY", reason: "For a test.", timeout_secs: 3 }).catch(() => {});
  const sheet = "document.querySelector('[data-keychain-prompt-sheet]')";
  check("a key that is asked for has its window", await page.until(sheet, 3000));
  await wanted;
  check("which goes when nobody waits for the key any more", await page.until(`!${sheet} && !document.querySelector('[data-topbar-secret-pill]')`, 5000));

  check("in the end nothing on screen is old", !(await stale()), await stale());
  const look = () => page.ev("document.dispatchEvent(new Event('visibilitychange'))");

  // A helper is open, and what it did never arrives. The thread is still brought up to date.
  await page.goto(`/?project=${here.project.id}&thread=${open.id}&lane=${helpers[1]}`);
  await page.until(`${row(open.id)}`);
  await page.settled();
  await page.ev("(() => { const real = window.fetch; window.__hung = 0; window.fetch = (url, init) => (String(url).includes('/timeline') ? (window.__hung++, new Promise(() => {})) : real(url, init)); })()");
  page.requests.length = 0;
  await look();
  check("the open helper is asked for", await page.until("window.__hung > 0", 3000));
  await sleep(1000);
  await look();
  await sleep(1000);
  check("and while it doesn't answer the thread is still refreshed", asked("/state") >= 2, asked("/state"));

  // News that arrives while the list is on its way goes on top of it, and not into the copy kept for "nothing changed".
  const quiet = here.threads[3].id;
  await page.goto(`/?project=${here.project.id}&thread=${open.id}`);
  await page.until(`${row(quiet)}?.dataset.threadStatus === "idle"`);
  await page.settled();
  await page.ev("(() => { const real = window.fetch; window.__lists = 0; window.__held = null; window.fetch = async (url, init) => { const res = await real(url, init); if (String(url).includes('/workspace/tree')) { window.__lists++; await window.__held; } return res; }; window.__held = new Promise((r) => (window.__release = r)); })()");
  await look();
  await page.until("window.__lists > 0", 3000);
  await page.emit(null, { type: "activity", of: quiet, status: "working", detail: "Old words" });
  await page.until(`${row(quiet)}.innerText.includes("Old words")`, 3000);
  await page.ev("window.__release()");
  await sleep(700);
  await page.emit(null, { type: "activity", of: quiet, status: null, detail: null });
  check("a thread that stops shows that", await page.until(`${row(quiet)}.dataset.threadStatus === "idle"`, 3000));
  const before = await page.ev("window.__lists");
  await look();
  await page.until(`window.__lists > ${before}`, 3000);
  await sleep(700);
  check("and a later refresh does not bring the old words back", await page.ev(`${row(quiet)}.dataset.threadStatus === "idle" && !${row(quiet)}.innerText.includes("Old words")`), await onScreen());

  check("no errors", page.errors.length === 0, page.errors.slice(0, 3));
}
