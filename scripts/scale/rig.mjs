// How much NB Code takes when many chats and helpers work at once. Linux only: it reads /proc.
//   NBD=path/to/nbd node scripts/scale/rig.mjs [chats] [helpers for each chat] [seconds] [port]
// It starts an NB Code of its own with a stand-in model, lets everything stream at the same time, opens chats like a
// person meanwhile, and prints one line of JSON. Memory is PSS: what processes share counts once.
import { execFileSync, spawn } from "node:child_process";
import { readFileSync, readdirSync, readlinkSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { startSandbox } from "../../apps/web/e2e/sandbox.mjs";

const [chats = 200, helpers = 10, seconds = 45, port = 7601] = process.argv.slice(2).map(Number);
const sleep = (ms) => new Promise((go) => setTimeout(go, ms));
const TICKS = Number(execFileSync("getconf", ["CLK_TCK"]));

/** The daemon and everything it started. */
function programs(root) {
  const parents = new Map();
  for (const pid of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
    try {
      parents.set(+pid, +readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ")[1]);
    } catch {}
  }
  const found = [root];
  for (let i = 0; i < found.length; i++) for (const [pid, parent] of parents) if (parent === found[i]) found.push(pid);
  return found;
}

function cost(root) {
  const all = { memory: 0, daemon: 0, swap: 0, cpu: 0, programs: 0, files: 0, threads: 0 };
  for (const pid of programs(root)) {
    try {
      const rollup = readFileSync(`/proc/${pid}/smaps_rollup`, "utf8");
      const kb = (name) => Number(rollup.match(new RegExp(`^${name}:\\s+(\\d+)`, "m"))?.[1] ?? 0);
      const stat = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ");
      all.memory += kb("Pss") / 1024;
      all.swap += kb("SwapPss") / 1024;
      if (pid === root) all.daemon = kb("Pss") / 1024;
      all.cpu += (Number(stat[11]) + Number(stat[12])) / TICKS;
      all.threads += Number(stat[17]);
      all.files += readdirSync(`/proc/${pid}/fd`).length;
      all.programs++;
    } catch {}
  }
  return all;
}

const share = (list, part) => Number((list.sort((a, b) => a - b)[Math.min(list.length - 1, Math.floor(list.length * part))] ?? NaN).toFixed(1));

const projects = Math.max(1, Math.ceil(chats / 5));
const model = spawn(process.execPath, [fileURLToPath(new URL("model.mjs", import.meta.url)), String(port + 7), String(seconds)], { stdio: ["ignore", "pipe", "inherit"] });
await new Promise((go) => model.stdout.once("data", go));
const sandbox = await startSandbox({ port, projects, threads: Math.ceil(chats / projects), messages: 24 });
try {
  const { api } = sandbox;
  await api("POST", "/api/settings/providers", { id: "mock", display_name: "Stand-in", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${port + 7}/v1`, default_model: "mock-1", allowed_models: ["mock-1"] });
  const all = sandbox.projects.flatMap(({ project, threads }) => threads.map((thread) => ({ project: project.id, id: thread.id }))).slice(0, chats);

  // A window that shows one chat, as the page keeps it open.
  const live = { events: 0, bytes: 0 };
  const socket = new WebSocket(`${sandbox.base.replace("http", "ws")}/api/events/ws`, ["nb-code", `nb-key.${sandbox.key}`]);
  socket.onmessage = ({ data }) => (live.events++, (live.bytes += data.length ?? 0));
  await new Promise((go, no) => ((socket.onopen = go), (socket.onerror = () => no(new Error("no live connection")))));
  socket.send(JSON.stringify({ type: "subscribe", threads: [all[0].id] }));

  await sleep(3000);
  const quiet = cost(sandbox.pid);
  await sleep(5000);
  const idle = cost(sandbox.pid);

  const began = Date.now();
  const refused = {};
  const note = (error) => {
    const why = error.message.replace(/thr_\w+|lane_\w+|proj_\w+/g, "…").slice(0, 160);
    refused[why] = (refused[why] ?? 0) + 1;
  };
  const jobs = all.flatMap(({ project, id }, c) => [
    () => api("POST", `/api/threads/${id}/send`, { content: `Move the header of part ${c}. [[read]]`, provider_id: "mock", model: "mock-1" }),
    ...Array.from({ length: helpers }, (_, h) => () => api("POST", `/api/projects/${project}/lanes`, { role: "scout", title: `Part ${c}-${h}`, prompt: `Look at header ${c}-${h}. [[read]]`, parent_thread_id: id, provider_id: "mock", model: "mock-1" })),
  ]);
  const wanted = jobs.length;
  let started = false;
  const starting = Promise.all(Array.from({ length: 32 }, async () => {
    for (let job; (job = jobs.shift()); ) await job().catch(note);
  })).then(() => ((started = true), Date.now() - began));

  const opened = [], health = [], samples = [];
  let last = idle, at = began, stop = false;
  const person = (async () => {
    for (let i = 0; !stop; i++) {
      for (const [times, path] of [[opened, `/api/threads/${all[(i * 37) % all.length].id}/state?tools=brief`], [health, "/api/health"]]) {
        const asked = performance.now();
        await api("GET", path).catch(note);
        times.push(performance.now() - asked);
      }
      await sleep(100);
    }
  })();
  let open, still = 0;
  do {
    await sleep(1000);
    const now = Date.now(), used = cost(sandbox.pid);
    open = await fetch(`http://127.0.0.1:${port + 7}/open`).then((res) => res.json());
    samples.push({ ...used, cores: (used.cpu - last.cpu) / ((now - at) / 1000), open: open.open });
    [last, at] = [used, now];
    // Nothing has streamed for a while although all were asked: what was refused won't come.
    still = started && open.open === 0 ? still + 1 : 0;
  } while (open.finished + open.dropped < wanted && still < 6 && Date.now() - began < seconds * 8000);
  const took = (Date.now() - began) / 1000 - still;
  stop = true;
  await person;
  socket.close();
  await sleep(4000);
  const before = cost(sandbox.pid);
  await sleep(5000);
  const after = cost(sandbox.pid);
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"), { readOnly: true });
  const states = Object.fromEntries(db.prepare("SELECT status, count(*) AS n FROM subagent_lanes GROUP BY status").all().map(({ status, n }) => [status, n]));
  db.close();
  const most = (what) => Math.max(...samples.map((sample) => sample[what]));
  const busy = samples.filter((sample) => sample.open > open.most / 2).map((sample) => sample.cores);
  console.log(JSON.stringify({
    chats, helpers: chats * helpers, wanted, at_once: open.most, finished: open.finished, dropped: open.dropped, took_s: Math.round(took), started_after_s: Math.round((await starting) / 1000),
    memory_mb: { idle: Math.round(idle.memory), most: Math.round(most("memory")), daemon_most: Math.round(most("daemon")), after: Math.round(after.memory), swap_most: Math.round(most("swap")) },
    kb_for_each: Math.round(((most("memory") - idle.memory) * 1024) / Math.max(1, open.most)),
    cores: { idle: Number(((idle.cpu - quiet.cpu) / 5).toFixed(3)), busy_median: share(busy, 0.5), most: Number(most("cores").toFixed(2)), after: Number(((after.cpu - before.cpu) / 5).toFixed(3)) },
    open_chat_ms: { p50: share(opened, 0.5), p95: share(opened, 0.95), worst: share(opened, 1), times: opened.length }, health_ms: { p50: share(health, 0.5), p95: share(health, 0.95), worst: share(health, 1) },
    programs_most: most("programs"), files_most: most("files"), threads_most: most("threads"), live, helpers_ended_as: states, refused,
  }));
} finally {
  await sandbox.close();
  model.kill();
}
