// Plays Claude Code: `claude --print` with JSON on both ends, with the messages the real one sends. What it does is
// written in the message it gets: [[build NAME]] leaves a command running until the file NAME is there, [[hold NAME]]
// works until then, and hears what is said meanwhile when it is done. A file NAME.next starts another build at the end.
// [[sh COMMAND]] runs a command like its Bash tool, [[nb TOOL]] calls one of NB Code's tools,
// [[nb TOOL of SERVER]] one of another server's, and all answer with what came back.
// [[full NAME]] fills its context and sums it up until the file is there. [[too long]] finds no room until it was told /compact.
// [[finish REASON]] ends its answer for this reason.
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
const say = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
if (args[0] === "--version") { console.log("2.1.355 (Claude Code)"); process.exit(0); }
if (args[0] === "auth") { say({ loggedIn: true, apiProvider: "firstParty" }); process.exit(0); }
if (!args.includes("--print")) process.exit(2);
// The app also asks for the models and limits this way, without a chat.
if (process.env.CLAUDE_STARTS && args.includes("--permission-prompt-tool")) appendFileSync(process.env.CLAUDE_STARTS, `${process.pid}\n`);

const session_id = args.includes("--resume") ? args[args.indexOf("--resume") + 1] : `s${process.pid}`;
const state = (state) => say({ type: "system", subtype: "session_state_changed", state, session_id });
const own = { parent_tool_use_id: null, session_id };
const answer = (text, read = 9, stop_reason = "end_turn") => {
  say({ type: "assistant", message: { model: "claude-nova-9", content: [{ type: "text", text }], usage: { input_tokens: read, output_tokens: 5 } }, ...own });
  say({ type: "result", is_error: false, stop_reason, result: text, usage: { input_tokens: 9, output_tokens: 5 }, session_id });
};
const running = new Map();
const changed = () => say({ type: "system", subtype: "background_tasks_changed", tasks: [...running.values()], session_id });
const there = (file) => new Promise((resolve) => { const look = setInterval(() => existsSync(file) && (clearInterval(look), resolve()), 50); });

function build(file) {
  running.set(file, { task_id: file, task_type: "local_bash", description: `Build ${file.split("/").pop()}`, start_time: Date.now() });
  changed();
  void there(file).then(() => {
    running.delete(file);
    changed();
    state("running");
    const next = existsSync(`${file}.next`);
    if (next) build(`${file}.2`);
    answer(next ? "The first half is built. The second runs now." : "The build is done and all of it works.");
    state("idle");
  });
}

/** Sums up its session, which holds `pre_tokens` before. */
const summedUp = (trigger, pre_tokens) => say({ type: "system", subtype: "compact_boundary", compact_metadata: { trigger, pre_tokens, post_tokens: 22_000 }, session_id });
async function fill(until) {
  say({ type: "assistant", message: { id: "full", model: "claude-nova-9", content: [{ type: "text", text: "Reading all of it." }], usage: { input_tokens: 2, cache_read_input_tokens: 360_000, output_tokens: 998 } }, ...own });
  await there(`${until}.start`);
  say({ type: "system", subtype: "status", status: "compacting", session_id });
  await there(until);
  say({ type: "system", subtype: "status", status: null, compact_result: "success", session_id });
  summedUp("auto", 361_000);
}

async function useTool(name, server = "nb-code") {
  const { connect, connectTo } = await import("./helpers.mjs");
  // The real one fills in its environment too.
  const config = readFileSync(args[args.indexOf("--mcp-config") + 1], "utf8").replace(/\$\{(\w+)\}/g, (_, name) => process.env[name]);
  const own = `${process.env.CLAUDE_CONFIG_DIR ?? process.env.HOME}/.claude.json`;
  const servers = { ...(existsSync(own) && JSON.parse(readFileSync(own, "utf8")).mcpServers), ...JSON.parse(config).mcpServers };
  const { url, headers, command, args: its, env } = servers[server];
  const nb = url ? connectTo(url, headers) : connect(command, its, env);
  const { failed, text } = await nb.call(name);
  nb.close();
  return `${failed ? "failed" : "worked"}: ${text.slice(0, 300)}`;
}

const queue = [];
let busy = false;
async function work() {
  if (busy) return;
  busy = true;
  while (queue.length) {
    say({ type: "system", subtype: "init", session_id, model: "claude-nova-9" });
    state("running");
    const heard = queue.splice(0);
    for (const { uuid, message } of heard) say({ type: "user", uuid, message, isReplay: true, ...own });
    const text = heard.map(({ message }) => (typeof message.content === "string" ? message.content : message.content.map((part) => part.text ?? "").join("\n"))).join("\n");
    const [, hold] = text.match(/\[\[hold (\S+)\]\]/) ?? [], [, file] = text.match(/\[\[build (\S+)\]\]/) ?? [];
    const [, full] = text.match(/\[\[full (\S+)\]\]/) ?? [];
    const short = `${process.env.HOME}/${session_id}.compacted`;
    if (text.trim() === "/compact") {
      // While there is such a file, it takes as long as the test wants.
      if (existsSync(`${process.env.HOME}/slow-compact`)) await there(`${process.env.HOME}/compact-now`);
      appendFileSync(short, "");
      summedUp("manual", 366_000);
      say({ type: "result", is_error: false, result: "", session_id });
      continue;
    }
    if (text.includes("[[too long]]") && !existsSync(short)) {
      say({ type: "result", subtype: "error_during_execution", is_error: true, result: "Prompt is too long", session_id });
      continue;
    }
    if (full) await fill(full);
    if (hold) await there(hold);
    const [, command] = text.match(/\[\[sh (.+?)\]\]/) ?? [], [, tool, server] = text.match(/\[\[nb (\S+?)(?: of (\S+))?\]\]/) ?? [];
    if (command) {
      const { stdout, stderr, status } = spawnSync("/bin/sh", ["-c", command], { encoding: "utf8" });
      answer(`exit ${status}: ${stdout}${stderr}`);
      continue;
    }
    if (tool) {
      answer(await useTool(tool, server));
      continue;
    }
    if (file) build(file);
    if (queue.length) continue;
    answer(file ? "I started the build. I look at it when it is done." : `I heard: ${text.split("\n").pop().replace(/\[\[.*?\]\]/g, "").trim()}`, full ? 22_500 : undefined, text.match(/\[\[finish (\w+)\]\]/)?.[1]);
  }
  busy = false;
  state("idle");
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const event = JSON.parse(line);
  if (event.type === "user") { queue.push(event); void work(); }
  if (event.type === "control_request" && event.request.subtype === "initialize") {
    const models = [{ value: "opus", resolvedModel: "claude-opus-5-6", supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"] }];
    say({ type: "control_response", response: { subtype: "success", request_id: event.request_id, response: { models } } });
  }
  if (event.type === "control_request" && event.request.subtype === "get_context_usage") {
    const response = { totalTokens: 361_000, maxTokens: 987_000, rawMaxTokens: 1_000_000, autoCompactThreshold: 367_000, isAutoCompactEnabled: true };
    say({ type: "control_response", response: { subtype: "success", request_id: event.request_id, response } });
  }
  if (event.type === "control_request" && event.request.subtype === "cancel_async_message") {
    const at = queue.findIndex(({ uuid }) => uuid === event.request.message_uuid);
    if (at >= 0) queue.splice(at, 1);
    say({ type: "control_response", response: { subtype: "success", request_id: event.request_id, response: { cancelled: at >= 0 } } });
  }
}).on("close", () => process.exit(0));
