// Memory of chats whose helpers run on the real Claude Code, in a sandbox NB Code. Linux only: it reads /proc.
//   NBD=target/release/nbd CHATS=200 HELPERS=10 node scripts/scale/claude-helpers.mjs
//   PROJECTS=1  HISTORY_KB=4 (what each has read before)  STEP=2 (seconds of its commands)  HOLD=20 (seconds at work)
//   SHARE=off for a program for each  LIMIT=100 (seconds)
// The model is a stand-in on this computer: it costs nothing, and nothing leaves the computer. `claude` has to be on the PATH.
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { startSandbox } from "../../apps/web/e2e/sandbox.mjs";

const set = (name, usual) => Number(process.env[name] ?? usual);
const [projects, chats, helpers] = [set("PROJECTS", 1), set("CHATS", 1), set("HELPERS", 10)];
const [historyKb, step, hold, limit] = [set("HISTORY_KB", 4), set("STEP", 2), set("HOLD", 20), set("LIMIT", 100)];
const shares = process.env.SHARE !== "off", model = "claude-opus-5-6", wanted = chats * helpers;
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const middle = (list) => list.toSorted((a, b) => a - b)[list.length >> 1] ?? 0;

const atWork = new Map(); // Each helper, and until when.
const [asked, tookMs] = [new Map(), new Map()]; // When its chat asked for a helper, and how long it took to its first request.
const [asks, waits] = [new Map(), new Map()]; // When each chat asked the model first, and when for the last time before it waits.
const spread = (times) => ({ middle: middle([...times.values()]), last: Math.max(0, ...times.values()) });
let began = 0;
const starter = { requests: 0, helpers: 0 };
const call = (name, input) => ({ name, input });

function answer({ system, messages }) {
  const content = messages.flatMap(({ content }) => (typeof content === "string" ? [{ type: "text", text: content }] : content));
  const results = content.filter(({ type }) => type === "tool_result").length;
  if (JSON.stringify(system ?? "").includes("You only start agents")) {
    const asked = messages.findLast(({ role }) => role === "user").content;
    const text = typeof asked === "string" ? asked : asked.map((part) => part.text ?? "").join("\n");
    const names = text.match(/^start (.+)$/m)?.[1].trim().split(" ") ?? [];
    starter.requests++;
    starter.helpers += names.length;
    return { calls: names.map((name) => call("Agent", { description: name, prompt: name })) };
  }
  const [, kind, number] = JSON.stringify(messages).match(/\[\[(chat|helper)-(\d+)\]\]/) ?? [];
  if (kind === "chat") {
    if (results > helpers) return { text: "They are done." };
    const step = results ? waits : asks;
    if (!step.has(number)) step.set(number, Date.now() - began);
    if (results) return { calls: [call("mcp__nb-code__nb_wait_subagents", {})] };
    const ask = (i) => ({ title: `helper-${number}-${i}`, prompt: `[[helper-${number * helpers + i}]] go`, role: "scout", provider_id: "claude", model });
    for (let i = 0; i < helpers; i++) asked.set(String(number * helpers + i), Date.now());
    return { calls: Array.from({ length: helpers }, (_, i) => call("mcp__nb-code__nb_spawn_subagent", ask(i))) };
  }
  if (kind !== "helper") return { text: "ok" };
  if (!tookMs.has(number)) tookMs.set(number, Date.now() - asked.get(number));
  if (results * 20 < historyKb) return { calls: [call("Bash", { command: `head -c 15000 /dev/urandom | base64 -w 100 # ${results}` })] };
  if (!atWork.has(number)) atWork.set(number, Date.now() + hold * 1000);
  return Date.now() > atWork.get(number) ? { text: "done" } : { text: "word ".repeat(30), calls: [call("Bash", { command: `sleep ${step}` })] };
}

let replies = 0;
const server = createServer(async (request, response) => {
  let body = "";
  for await (const chunk of request) body += chunk;
  if (!request.url.includes("/messages") || request.url.includes("count_tokens")) return response.end(`{"input_tokens":1,"data":[]}`);
  const { text, calls = [] } = answer(JSON.parse(body)), id = ++replies;
  response.writeHead(200, { "content-type": "text/event-stream" });
  const say = (type, more = {}) => response.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...more })}\n\n`);
  const usage = { input_tokens: 100, output_tokens: 1 };
  say("message_start", { message: { id: `m${id}`, type: "message", role: "assistant", model, content: [], stop_reason: null, usage } });
  const blocks = [...(text ? [{ type: "text", text }] : []), ...calls.map((it, i) => ({ type: "tool_use", id: `toolu_${id}_${i}`, ...it }))];
  for (const [index, block] of blocks.entries()) {
    say("content_block_start", { index, content_block: { ...block, ...(block.text ? { text: "" } : { input: {} }) } });
    for (const word of block.text?.split(/(?<= )/) ?? []) {
      say("content_block_delta", { index, delta: { type: "text_delta", text: word } });
      await sleep(40);
    }
    if (block.input) say("content_block_delta", { index, delta: { type: "input_json_delta", partial_json: JSON.stringify(block.input) } });
    say("content_block_stop", { index });
  }
  say("message_delta", { delta: { stop_reason: calls.length ? "tool_use" : "end_turn" }, usage: { output_tokens: 40 } });
  say("message_stop");
  response.end();
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));

/** Memory in MB of NB Code and of the Claude Codes below it. `own` is what no other program uses too. */
function look(daemon) {
  const parents = new Map();
  for (const pid of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
    try {
      parents.set(+pid, +readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ")[1]);
    } catch {} // It has just ended.
  }
  const below = [daemon], sum = { at: Date.now(), programs: 0, claude: 0, own: 0, daemon: 0, cpu: 0, daemonCpu: 0 };
  for (const pid of below) for (const [child, parent] of parents) if (parent === pid) below.push(child);
  for (const pid of below) {
    try {
      const memory = readFileSync(`/proc/${pid}/smaps_rollup`, "utf8"), of = (name) => memory.match(new RegExp(`^${name}:\\s+(\\d+)`, "m"))[1] / 1024;
      const times = readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ");
      if (pid === daemon) [sum.daemon, sum.daemonCpu] = [of("Pss"), (+times[11] + +times[12]) / 100];
      if (!readFileSync(`/proc/${pid}/cmdline`, "utf8").includes("stream-json")) continue;
      sum.programs++;
      sum.claude += of("Pss");
      sum.own += of("Anonymous");
      sum.cpu += (+times[11] + +times[12]) / 100;
    } catch {}
  }
  return sum;
}

const env = { IS_SANDBOX: "1", ANTHROPIC_API_KEY: "none", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1" };
const sandbox = await startSandbox({ port: set("PORT", 7790), projects, threads: Math.ceil(chats / projects), messages: 0, env });
try {
  const { api, root, pid } = sandbox, home = join(root, "claude");
  mkdirSync(home);
  writeFileSync(join(home, ".claude.json"), "{}");
  const provider = { id: "claude", display_name: "Claude", driver: "claude_cli", enabled: true, home_path: home, default_model: model, allowed_models: [model] };
  await api("POST", "/api/settings/providers", { ...provider, base_url: `http://127.0.0.1:${server.address().port}` });
  const { harness } = await api("GET", "/api/settings");
  await api("PUT", "/api/settings/harness", { ...harness, share_programs: shares });
  for (const { project } of sandbox.projects) await api("PATCH", `/api/projects/${project.id}`, { ...project, autonomy_policy: "full_bypass" });
  began = Date.now();
  const all = sandbox.projects.flatMap(({ threads }) => threads).slice(0, chats);
  await Promise.all(all.map((chat, i) => api("POST", `/api/threads/${chat.id}/send`, { content: `[[chat-${i}]] go`, provider_id: "claude", model, effort: "high" })));

  // The last seconds count: all are at work then, and the chats have nothing left to do but wait.
  const seen = [];
  let peak = 0, allAfter = null, workFrom = null;
  while (Date.now() - began < limit * 1000) {
    await sleep(1000);
    const now = look(pid);
    peak = Math.max(peak, now.own + now.daemon);
    seen.push(now);
    if (atWork.size < wanted) continue;
    allAfter ??= (Date.now() - began) / 1000;
    workFrom ??= now;
    if (Date.now() + 2000 > Math.min(...atWork.values())) break;
  }
  const rested = seen.slice(-8), of = (name) => Math.round(middle(rested.map((it) => it[name])) * 10) / 10;
  const cores = (name) => Math.round(((rested.at(-1)[name] - rested[0][name]) / ((rested.at(-1).at - rested[0].at) / 1000)) * 100) / 100;
  console.log(
    JSON.stringify({
      shares, chats, helpers: wanted, reached: atWork.size, history_kb: historyKb, all_at_work_after_s: allAfter && Math.round(allAfter),
      first_request_after_ms: { middle: middle([...tookMs.values()]), last: Math.max(...tookMs.values()) },
      // When a chat's program was up and asked for the first time, and when it had nothing left to do but wait.
      chat_ms: { asks: spread(asks), waits: spread(waits) }, most_programs: Math.max(...seen.map((it) => it.programs)),
      programs: of("programs"), claude_mb: of("claude"), claude_own_mb: of("own"), own_mb_per_helper: Math.round((of("own") / atWork.size) * 100) / 100,
      daemon_mb: of("daemon"), peak_own_and_daemon_mb: Math.round(peak), claude_cores: cores("cpu"),
      // From when all are at work: their steps come in waves, so a few seconds say little.
      claude_cores_at_work: workFrom && Math.round(((seen.at(-1).cpu - workFrom.cpu) / ((seen.at(-1).at - workFrom.at) / 1000)) * 100) / 100, daemon_cores: cores("daemonCpu"), starter,
    }),
  );
} finally {
  await sandbox.close();
  server.close();
  process.exit();
}
