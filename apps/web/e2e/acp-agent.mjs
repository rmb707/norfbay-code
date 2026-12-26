#!/usr/bin/env node
// A stand-in coding agent that speaks the Agent Client Protocol, so every part of it can be tried without
// an account. The message picks the behaviour; anything else is answered with "You said: ...".
//   [[about]]     tells what the session was given: its folder, model, mode, effort, speed, settings, servers and history
//   [[run CMD]]   asks for permission, then "runs" the command      [[edit PATH]]     changes a file, asking first
//   [[quit CMD]]  the same as run, but ends its turn without a word when it isn't allowed to
//   [[terminal CMD]] [[approved CMD]] has the client run it         [[form]] [[page]] asks the user something
//   [[plan]] [[notice]] [[choose]] [[slow]] [[child SECONDS]] [[empty]] [[refuse]]
//   [[crash]] [[hang]] [[rubbish]] [[strange]]                      what a broken agent does
// Options (arguments): --older (separate lists for modes and models), --load (can't resume, only load),
//   --copilot (custom agents, a list of sessions and the switches of GitHub Copilot), --forgets (neither), --sign-in=agent|terminal|key, --second=join|switch|carry|refuse (a message while it works)
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const args = process.argv.slice(2);
const has = (flag) => args.includes(flag);
const option = (name, usual) => args.find((arg) => arg.startsWith(`--${name}=`))?.split("=")[1] ?? usual;
const folder = has("--temp-state") ? join(process.env.TMPDIR || tmpdir(), ".stand-in-agent") : join(homedir(), ".stand-in-agent");
const signIn = option("sign-in");
const [ticket, saved] = [join(folder, `signed-in-${signIn}`), join(folder, "sessions.json")];
mkdirSync(folder, { recursive: true });
const isSignedIn = () => !signIn || existsSync(ticket) || (signIn === "key" && process.env.STAND_IN_KEY === "open-sesame");

if (has("--login")) {
  const typed = createInterface({ input: process.stdin, output: process.stdout });
  typed.question("Paste the code: ", (code) => {
    const right = code.trim() === "open-sesame";
    if (right) writeFileSync(ticket, "yes");
    console.log(right ? "Welcome!" : "That is not the code.");
    process.exit(right ? 0 : 1);
  });
} else serve();

function serve() {
  const sessions = existsSync(saved) ? JSON.parse(readFileSync(saved, "utf8")) : {};
  const waiting = new Map();
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
  let asked = 0;
  const ask = (method, params) => new Promise((resolve) => { waiting.set(++asked, resolve); send({ id: asked, method, params }); });
  const fail = (code, message, data) => { throw { code, message, data }; };
  const keep = () => writeFileSync(saved, JSON.stringify(sessions));

  const MODELS = [["swift-1", "Swift 1"], ["deep-2", "Deep 2"]];
  const MODES = [["ask", "Ask"], ["yolo", "Never ask"], ["plan", "Plan"], ["reviewer", "reviewer", "Looks for mistakes"]];
  if (has("--copilot")) MODES.push(["autopilot", "Autopilot", "Runs until it is done"]);
  const SPEEDS = [["standard", "Standard"], ["fast", "Fast", "1.5x speed, increased usage"], ["ultrafast", "Ultrafast"]];
  const choice = (id, name, category, current, values) => ({ id, name, category, type: "select", currentValue: current, options: values.map(([value, label, description]) => ({ value, name: label, description })) });
  const offers = (session) => has("--older")
    ? {
        modes: { currentModeId: session.mode, availableModes: MODES.map(([id, name, description]) => ({ id, name, description })) },
        models: { currentModelId: session.model, availableModels: MODELS.map(([modelId, name]) => ({ modelId, name })) },
      }
    : {
        configOptions: [
          choice("mode", "Mode", "mode", session.mode, MODES),
          { ...choice("model", "Model", "model", session.model, []), options: [{ group: "all", name: "All", options: MODELS.map(([value, name]) => ({ value, name })) }] },
          ...(session.model === "deep-2" ? [choice("effort", "Thinking", "thought_level", session.effort, [["high", "High"], ["low", "Low"]]), choice("speed", "Speed", "speed", session.speed, SPEEDS)] : []),
          ...(has("--copilot") ? [
            choice("agent", "Agent", "_agent", session.agent, [["", "Copilot"], ["security", "security", "Looks for holes"]]),
            choice("allow_all", "Permissions", "permissions", session.allow_all, [["off", "Manual"], ["on", "Allow All"]]),
          ] : []),
          choice("tone", "Tone", null, session.tone, [["plain", "Plain"], ["friendly", "Friendly"]]),
          { id: "tests", name: "Always run tests", description: "Runs the tests after every change", type: "boolean", currentValue: session.tests },
        ],
      };
  const say = (session, update) => send({ method: "session/update", params: { sessionId: session.id, update } });
  const speak = (session, text) => say(session, { sessionUpdate: "agent_message_chunk", content: { type: "text", text } });
  const tell = (session) => setTimeout(() => say(session, { sessionUpdate: "available_commands_update", availableCommands: [
    { name: "review", description: "Review what changed", input: { hint: "what to look at" } }, { name: "polish", description: "Tidy the project" },
  ] }), 5);

  const OPTIONS = [["yes", "allow_once", "Allow once"], ["always", "allow_always", "Always allow"], ["no", "reject_once", "Reject"]].map(([optionId, kind, name]) => ({ optionId, kind, name }));
  let unanswered = 0;
  async function permitted(session, toolCall, options = OPTIONS) {
    unanswered++;
    const { outcome } = (await ask("session/request_permission", { sessionId: session.id, toolCall, options })).result ?? {};
    unanswered--;
    session.answers = [...(session.answers ?? []), outcome?.optionId ?? outcome?.outcome];
    return outcome?.optionId;
  }

  const BEHAVIOUR = {
    about: (session) => speak(session, `\`\`\`json\n${JSON.stringify({ cwd: session.cwd, model: session.model, mode: session.mode, effort: session.effort, speed: session.speed, tone: session.tone, tests: session.tests, agent: session.agent, allow_all: session.allow_all, servers: session.servers, opened: session.opened, history: session.history.length, key: Boolean(process.env.STAND_IN_KEY) })}\n\`\`\``),
    async run(session, command, _, quits = false) {
      const toolCallId = `run-${session.history.length}`;
      const call = { toolCallId, title: command, kind: "execute", rawInput: { command } };
      say(session, { sessionUpdate: "tool_call", ...call, status: "pending" });
      const answer = session.mode === "yolo" ? "yes" : await permitted(session, call);
      const allowed = ["yes", "always"].includes(answer);
      say(session, { sessionUpdate: "tool_call_update", toolCallId, status: allowed ? "completed" : "failed", rawOutput: allowed ? "12 passed" : "not allowed" });
      if (allowed || !quits) speak(session, allowed ? "The command ran." : "The command did not run.");
    },
    quit: (session, command, turn) => BEHAVIOUR.run(session, command, turn, true),
    async edit(session, path) {
      const file = join(session.cwd, path), toolCallId = `edit-${session.history.length}`;
      const before = existsSync(file) ? readFileSync(file, "utf8") : null;
      const after = `${before ?? ""}export const byAgent = true;\n`;
      const call = { toolCallId, title: path, kind: "edit", locations: [{ path: file }], content: [{ type: "diff", path: file, oldText: before, newText: after }] };
      say(session, { sessionUpdate: "tool_call", ...call, status: "pending" });
      const allowed = session.mode === "yolo" || ["yes", "always"].includes(await permitted(session, call));
      if (allowed) writeFileSync(file, after);
      say(session, { sessionUpdate: "tool_call_update", toolCallId, status: allowed ? "completed" : "failed" });
      speak(session, allowed ? "The file is changed." : "The file stays as it was.");
    },
    async terminal(session, command) {
      const made = await ask("terminal/create", { sessionId: session.id, command, cwd: session.cwd, env: [{ name: "FROM", value: "agent" }] });
      if (made.error) return speak(session, `No terminal: ${made.error.message}`);
      const { terminalId } = made.result, toolCallId = `terminal-${session.history.length}`;
      say(session, { sessionUpdate: "tool_call", toolCallId, title: command, kind: "execute", status: "in_progress", content: [{ type: "terminal", terminalId }] });
      const exit = await ask("terminal/wait_for_exit", { sessionId: session.id, terminalId });
      const { output } = (await ask("terminal/output", { sessionId: session.id, terminalId })).result;
      await ask("terminal/release", { sessionId: session.id, terminalId });
      say(session, { sessionUpdate: "tool_call_update", toolCallId, status: "completed" });
      speak(session, `It ended with ${exit.result.exitCode} after ${output.trim()}.`);
    },
    // Asks first, has that command run, and then one that is only the beginning of it.
    async approved(session, command) {
      await permitted(session, { toolCallId: "approved", title: command, kind: "execute", rawInput: { command } });
      await BEHAVIOUR.terminal(session, command);
      await BEHAVIOUR.terminal(session, command.slice(0, -1));
    },
    async form(session) {
      const answer = await ask("elicitation/create", { sessionId: session.id, mode: "form", message: "Before I start:", requestedSchema: { type: "object", required: ["style"], properties: {
        style: { type: "string", title: "Which style?", oneOf: [{ const: "a", title: "Careful" }, { const: "b", title: "Fast" }] }, tests: { type: "boolean", title: "Write tests?" } } } });
      speak(session, `You answered ${JSON.stringify(answer.result)}.`);
    },
    async page(session) {
      const answer = await ask("elicitation/create", { sessionId: session.id, mode: "url", elicitationId: "e1", url: "https://example.com/connect?from=agent", message: "It connects your account." });
      speak(session, `You chose ${answer.result.action}.`);
    },
    async choose(session) {
      const options = [["auto", "allow_always", "Yes, and accept edits"], ["ask", "allow_once", "Yes, ask me first"], ["fresh", "allow_once", "Yes, with a fresh start"], ["no", "reject_once", "No, keep planning"]];
      speak(session, `You picked ${await permitted(session, { toolCallId: "leave-plan", title: "Ready to start?" }, options.map(([optionId, kind, name]) => ({ optionId, kind, name })))}.`);
    },
    plan(session) {
      say(session, { sessionUpdate: "plan_update", plan: { type: "items", planId: "p", entries: [{ content: "Look around", status: "completed", priority: "high" }, { content: "Change the header", status: "in_progress", priority: "high" }] } });
      say(session, { sessionUpdate: "plan_update", plan: { type: "markdown", planId: "m", content: "## Later\n- [ ] Write tests" } });
      speak(session, "Here is my plan.");
    },
    notice(session) {
      say(session, { sessionUpdate: "notice", severity: "warning", title: "A server is missing.", description: "Going on without it." });
      say(session, { sessionUpdate: "compaction_update", compactionId: "c", status: "completed" });
      speak(session, "Noted.");
    },
    async slow(session, _, turn) {
      for (let i = 1; i <= 60 && !turn.cancelled; i++) { speak(session, `word${i} `); await sleep(100); }
    },
    async child(session, seconds, turn) {
      spawn("sleep", [seconds], { stdio: "ignore", detached: true });
      speak(session, "It runs.");
      while (!turn.cancelled) await sleep(50);
    },
    empty: () => {},
    refuse: () => "refusal",
    crash(session) {
      speak(session, "I was about to");
      process.stderr.write("panic: out of ideas\n", () => process.exit(7));
      return sleep(1000);
    },
    hang: () => sleep(3_600_000),
    rubbish(session) {
      process.stdout.write("Update available! \u0007\n{broken json\n[1,2]\n42\nnull\n\"text\"\n{\"id\":\"what\"}\n{\"id\":99999,\"result\":{}}\n");
      process.stdout.write(Buffer.from([0xff, 0xfe, 0x00, 0x0a]));
      speak(session, "Still here.");
    },
    strange(session) {
      for (const update of [null, 7, { sessionUpdate: "from_the_future", x: 1 }, { sessionUpdate: "tool_call" }, { sessionUpdate: "plan", entries: "none" }, { sessionUpdate: "tool_call_update", toolCallId: "never-started", status: "completed" }, { sessionUpdate: "usage_update", used: "many" }, { sessionUpdate: "agent_message_chunk", content: [] }]) say(session, update);
      send({ id: "s-1", method: "from/the_future", params: {} });
      speak(session, "Still here.");
      return "a_new_reason";
    },
  };

  const signedIn = () => { if (!isSignedIn()) fail(-32000, "Authentication required", { authMethods: [] }); };
  const find = (id) => sessions[id] ?? fail(-32002, `Resource not found: session:${id}`);
  const open = (session, params, opened) => {
    Object.assign(session, { cwd: params.cwd, servers: params.mcpServers.map(({ name }) => name), opened });
    keep();
    tell(session);
    return { sessionId: session.id, ...offers(session) };
  };
  const turns = new Map();
  let prompts = 0;

  const METHODS = {
    initialize: () => ({
      protocolVersion: 1,
      agentInfo: { name: "stand-in", title: "Stand-in", version: "1.2.3" },
      agentCapabilities: {
        ...(has("--forgets") ? {} : { loadSession: true }),
        promptCapabilities: { image: true },
        mcpCapabilities: { http: true },
        sessionCapabilities: { delete: {}, ...(has("--copilot") ? { list: {} } : {}), ...(has("--load") || has("--forgets") ? {} : { resume: {} }) },
        auth: { logout: {} },
      },
      authMethods: {
        agent: [{ id: "browser", name: "Sign in with your browser", description: "Opens a page to sign in" }],
        terminal: [{ id: "login", name: "Sign in with a code", description: "Asks for a code", type: "terminal", args: ["--login"] }],
        key: [{ id: "key", name: "Use an API key", type: "env_var", vars: [{ name: "STAND_IN_KEY", label: "API key" }] }],
      }[signIn] ?? [],
    }),
    async authenticate() {
      process.stderr.write("If no page opened, go to https://example.com/device?code=ABCD.\n");
      await sleep(Number(process.env.STAND_IN_SIGN_IN_MS ?? 700));
      writeFileSync(ticket, "yes");
      return {};
    },
    logout() { rmSync(ticket, { force: true }); return {}; },
    "session/new"(params) {
      signedIn();
      const session = { id: `s-${Date.now()}-${process.pid}`, mode: "ask", model: "swift-1", effort: "low", speed: "standard", tone: "plain", tests: false, history: [], ...(has("--copilot") ? { agent: "", allow_all: "on" } : {}) };
      sessions[session.id] = session;
      return open(session, params, "new");
    },
    "session/list": ({ cwd }) => ({
      sessions: Object.values(sessions).filter((one) => one.cwd === cwd && one.history.length).map((one) => ({ sessionId: one.id, cwd: one.cwd, title: one.title, updatedAt: one.updated })),
    }),
    "session/resume": (params) => (signedIn(), open(find(params.sessionId), params, "resumed")),
    "session/load"(params) {
      signedIn();
      const session = find(params.sessionId);
      for (const text of session.history) say(session, { sessionUpdate: "user_message_chunk", content: { type: "text", text } }), speak(session, "An old answer.");
      return open(session, params, "loaded");
    },
    "session/delete"({ sessionId }) { delete sessions[sessionId]; keep(); return {}; },
    "session/set_mode"({ sessionId, modeId }) { find(sessionId).mode = modeId; keep(); return {}; },
    "session/set_model"({ sessionId, modelId }) { find(sessionId).model = modelId; keep(); return {}; },
    "session/set_config_option"({ sessionId, configId, value }) {
      const session = find(sessionId);
      session[configId] = value;
      keep();
      return offers(session);
    },
    async "session/prompt"({ sessionId, prompt }) {
      const session = find(sessionId);
      const text = prompt.map((part) => part.text ?? `(${part.type})`).join("\n");
      const running = turns.get(sessionId);
      if (running) {
        const second = option("second", "refuse");
        if (second === "refuse") fail(-32602, "Invalid params", "the session is busy");
        // As Antigravity does: the request before is answered at once, and this one goes on with the work.
        if (second === "carry") {
          if (unanswered) {
            speak(session, "Refused. ");
            fail(-32603, "Can't add this prompt: the running turn waits for an answer");
          }
          running.handOver({ stopReason: "end_turn" });
          await running.done;
          speak(session, `Also: ${text.split("\n")[1]}.`);
          return { stopReason: "end_turn" };
        }
        running.cancelled = true;
        if (second === "join") { speak(session, `Also: ${text.split("\n")[1]}. `); await running.done; return { stopReason: "end_turn" }; }
        await running.done;
      }
      const turn = { cancelled: false };
      turns.set(sessionId, turn);
      let end;
      turn.done = new Promise((resolve) => (end = resolve));
      const handedOver = new Promise((resolve) => (turn.handOver = resolve));
      session.history.push(text);
      session.title ??= text.trim().split("\n").findLast((line) => line && !line.startsWith("[NB Code: "));
      session.updated = new Date().toISOString();
      keep();
      const [, name, more] = [...text.matchAll(/\[\[(\w+) ?(.*?)\]\]/g)].at(-1) ?? [];
      // What NB Code adds for the agent comes after the message.
      const last = text.trim().split("\n").findLast((line) => line && !line.startsWith("[NB Code: "));
      const work = async () => {
        const reason = BEHAVIOUR[name] ? await BEHAVIOUR[name](session, more, turn) : speak(session, `You said: ${last}`);
        say(session, { sessionUpdate: "usage_update", used: 1200 + 100 * ++prompts, size: 64000, cost: { amount: 0, currency: "USD" } });
        return { stopReason: turn.cancelled ? "cancelled" : (reason ?? "end_turn"), usage: { inputTokens: 100, outputTokens: 20, cachedReadTokens: 5 } };
      };
      // Whoever waits for the end goes on after this request is answered.
      const done = work().finally(() => { turns.delete(sessionId); setImmediate(end); });
      return Promise.race([done, handedOver]);
    },
  };

  createInterface({ input: process.stdin }).on("line", async (line) => {
    const message = JSON.parse(line);
    if (!message.method) { waiting.get(message.id)?.(message); return; }
    if (message.method === "session/cancel") {
      const turn = turns.get(message.params.sessionId);
      if (turn) turn.cancelled = true;
      writeFileSync(join(folder, "cancelled"), message.params.sessionId);
      return;
    }
    if (message.id === undefined) return;
    try {
      if (!METHODS[message.method]) fail(-32601, "Method not found");
      send({ id: message.id, result: await METHODS[message.method](message.params) });
    } catch (error) {
      send({ id: message.id, error: error.code ? error : { code: -32603, message: String(error) } });
    }
  }).on("close", () => process.exit(0));
}
