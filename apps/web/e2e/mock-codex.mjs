// Plays Codex: `codex app-server`, with the messages the real one sends. What it does is written in the message it
// gets: [[run COMMAND]], [[edit FILE]], [[ask]], [[wait]] for another message, [[sleep NAME]], [[recall]] or [[limits]].
// [[finish STATUS]] ends its turn with that one.
// In plan mode it answers with a plan. A goal is reached in its second turn, or in the one it names: [[turns NUMBER]].
// Sessions are kept in CODEX_STATE, so that they can be continued, copied and shortened.
import { spawn } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const [command, second] = process.argv.slice(2);
const say = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);

if (command === "debug" && second === "models") {
  say({ models: [{ slug: "gpt-nova-9", display_name: "GPT Nova 9", context_window: 500_000, supported_reasoning_levels: [{ effort: "low" }, { effort: "high" }], service_tiers: [{ id: "priority", name: "Fast", description: "1.5x speed" }] }] });
  process.exit(0);
}
if (command === "login") {
  console.log("Logged in using ChatGPT");
  process.exit(0);
}
if (command === "--version") {
  console.log("codex-cli 0.179.0");
  process.exit(0);
}
if (command !== "app-server") process.exit(2);

const file = process.env.CODEX_STATE;
const sessions = () => (existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {});
const save = (id, turns) => writeFileSync(file, JSON.stringify({ ...sessions(), [id]: turns }));

const answers = new Map();
let asked = 0;
let session;
let turn;
let turns = 0;
let goal;
/** What a turn says about these goes for the ones after it too. */
let tier;
let mode = "default";
let steered = () => {};

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const note = (method, params) => say({ method, params: { threadId: session, turnId: turn, ...params } });
const ask = (method, params) => new Promise((resolve) => {
  const id = `q${++asked}`;
  answers.set(id, resolve);
  say({ id, method, params: { threadId: session, turnId: turn, ...params } });
});
const next = () => (turn = `${session}-t${process.pid}-${++turns}`);
const begin = () => {
  note("turn/started", { turn: { id: turn, status: "inProgress" } });
};
/** Says which message it reads now. */
const read = (id, text) => {
  for (const when of ["item/started", "item/completed"]) note(when, { item: { type: "userMessage", id: `u-${id}`, clientId: id, content: [{ type: "text", text }] } });
};
const end = (said, tokens, status = "completed") => {
  save(session, [...(sessions()[session] ?? []), { turn, said }]);
  note("thread/tokenUsage/updated", { tokenUsage: { total: {}, last: { totalTokens: tokens, inputTokens: tokens - 100, cachedInputTokens: 0, outputTokens: 100 }, modelContextWindow: 475_000 } });
  note("turn/completed", { turn: { id: turn, status } });
  turn = undefined;
};
const text = (words, phase = "final_answer") => {
  const id = `m${turns}-${words.length}`;
  note("item/started", { item: { type: "agentMessage", id, text: "" } });
  note("item/agentMessage/delta", { itemId: id, delta: words });
  note("item/completed", { item: { type: "agentMessage", id, text: words, phase } });
};

async function work(id, said, policy, sandbox) {
  const wants = (what) => said.match(new RegExp(`\\[\\[${what} ?([^\\]]*)\\]\\]`))?.[1];
  begin();
  read(id, said);
  const limits = `${tier ?? "usual"} speed, ${mode} mode, ${sandbox}`;
  if (mode === "plan") {
    const [message, plan, words] = [`m${turns}`, `p${turns}`, "1. Rename the page\n2. Check the links\n"];
    note("item/agentMessage/delta", { itemId: message, delta: `I looked around with ${limits}.\n\n` });
    note("item/started", { item: { type: "plan", id: plan, text: "" } });
    for (const delta of words.split(/(?<= )/)) note("item/plan/delta", { itemId: plan, delta });
    note("item/completed", { item: { type: "plan", id: plan, text: words } });
    note("item/completed", { item: { type: "agentMessage", id: message, text: `I looked around with ${limits}.\n\n`, phase: null } });
  }
  if (wants("limits") !== undefined || said.includes("Go ahead with the plan")) text(`I work with ${limits}.`);
  if (wants("run")) {
    text("I'll run it.", "commentary");
    const step = { type: "commandExecution", id: "c1", command: `/bin/bash -lc '${wants("run")}'` };
    note("item/started", { item: { ...step, status: "inProgress" } });
    const { decision } = policy === "untrusted" ? await ask("item/commandExecution/requestApproval", { itemId: "c1", command: step.command }) : { decision: "accept" };
    const ran = decision.startsWith("accept");
    note("item/completed", { item: { ...step, status: ran ? "completed" : "declined", exitCode: ran ? 0 : null, aggregatedOutput: ran ? "12 passed" : null } });
    text(ran ? "The command ran." : "I left the command out.");
  }
  if (wants("edit")) {
    const step = { type: "fileChange", id: "f1", changes: [{ path: `${process.cwd()}/${wants("edit")}`, kind: { type: "update" }, diff: "@@ -1 +1 @@\n-Total\n+Total with tax\n" }] };
    note("item/started", { item: { ...step, status: "inProgress" } });
    const { decision } = await ask("item/fileChange/requestApproval", { itemId: "f1" });
    note("item/completed", { item: { ...step, status: decision.startsWith("accept") ? "completed" : "declined" } });
    text(decision.startsWith("accept") ? "The file is changed." : "I left the file alone.");
  }
  if (wants("ask") !== undefined) {
    const { answers: chosen } = await ask("item/tool/requestUserInput", { itemId: "a1", questions: [{ id: "colour", header: "Colour", question: "Which colour should the button be?", options: [{ label: "Blue", description: "Like the links" }, { label: "Green", description: "Like the logo" }] }] });
    text(`The button is ${chosen.colour.answers[0]}.`);
  }
  if (wants("wait") !== undefined) {
    note("turn/plan/updated", { plan: [{ step: "Read the layout", status: "completed" }, { step: "Change the header", status: "inProgress" }] });
    note("item/started", { item: { type: "commandExecution", id: "w1", command: "npm test", status: "inProgress" } });
    said += `\n${await new Promise((resolve) => { steered = resolve; })}`;
    note("item/completed", { item: { type: "commandExecution", id: "w1", command: "npm test", status: "completed", exitCode: 0 } });
    text(`Then I'll also do this: ${said.split("\n").pop()}`);
  }
  if (wants("sleep")) {
    note("item/started", { item: { type: "commandExecution", id: "s1", command: `sleep ${wants("sleep")}`, status: "inProgress" } });
    // In a group of its own, as Codex starts its commands.
    await new Promise((resolve) => spawn("sleep", [wants("sleep")], { detached: true, stdio: "ignore" }).on("exit", resolve));
  }
  if (wants("recall") !== undefined) {
    const known = (sessions()[session] ?? []).map((past) => past.said.match(/fact: (\w+)/)?.[1] ?? (past.said === "(shortened)" ? "(shortened)" : null)).filter(Boolean);
    text(`I know: ${known.join(", ") || "nothing"}.`);
  }
  if (/fact: \w+/.test(said)) text("Noted.");
  // Long enough for the goal, which comes once the turn runs.
  await pause(150);
  if (goal) text("Part 1 is done.");
  end(said, 20_000, wants("finish"));
  for (let at = 2; goal; at++) {
    await pause(300);
    if (!goal) return;
    next();
    begin();
    if (at < goal.turns) text(`Part ${at} is done.`);
    else {
      goal = undefined;
      note("thread/goal/updated", { goal: { threadId: session, status: "complete" } });
      text("Everything is done. The goal is reached.");
    }
    end("(goal)", 24_000);
  }
}

const open = (id) => { session = id; return { thread: { id } }; };
const requests = {
  initialize: () => ({ userAgent: "nb_code/0.179.0 (Test)" }),
  "account/read": () => ({ account: { type: "chatgpt" }, requiresOpenaiAuth: true }),
  "account/rateLimits/read": () => {
    const window = (usedPercent, windowDurationMins, hours) => ({ usedPercent, windowDurationMins, resetsAt: Math.round(Date.now() / 1000) + hours * 3600 });
    return { rateLimits: { limitId: "codex", planType: "plus", primary: window(38, 300, 2), secondary: window(21, 10_080, 90) } };
  },
  "thread/start": () => open(`s${Date.now()}`),
  "thread/resume": ({ threadId }) => (sessions()[threadId] ? open(threadId) : undefined),
  "thread/fork": ({ threadId, lastTurnId }) => {
    const past = sessions()[threadId];
    const last = past?.findIndex((one) => one.turn === lastTurnId) ?? -1;
    if (last < 0) return undefined;
    const copy = open(`s${Date.now()}`);
    save(session, past.slice(0, last + 1));
    return copy;
  },
  "turn/start": ({ clientUserMessageId, input, approvalPolicy, sandboxPolicy, serviceTier, collaborationMode }) => {
    if (serviceTier !== undefined) tier = serviceTier;
    mode = collaborationMode?.mode ?? mode;
    setImmediate(() => work(clientUserMessageId, input[0].text, approvalPolicy, sandboxPolicy.type));
    return { turn: { id: next() } };
  },
  "turn/steer": ({ clientUserMessageId, input }) => {
    setImmediate(() => { read(clientUserMessageId, input[0].text); steered(input[0].text); });
    return { turnId: turn };
  },
  "thread/goal/set": ({ status, objective }) => {
    goal = status === "active" ? { turns: Number(objective.match(/\[\[turns (\d+)\]\]/)?.[1] ?? 2) } : undefined;
    note("thread/goal/updated", { goal: { threadId: session, status } });
    return {};
  },
  "thread/goal/clear": () => ({ cleared: false }),
  "thread/compact/start": () => {
    setTimeout(() => {
      save(session, []);
      next();
      begin();
      note("item/completed", { item: { type: "contextCompaction", id: "k1" } });
      end("(shortened)", 3000);
    }, 100);
    return {};
  },
  "thread/backgroundTerminals/list": () => ({ data: [] }),
};

const input = createInterface({ input: process.stdin });
input.on("line", (line) => {
  const message = JSON.parse(line);
  if (!message.method) {
    answers.get(message.id)?.(message.result);
    return;
  }
  if (message.id === undefined) return;
  const result = requests[message.method]?.(message.params ?? {});
  say(result === undefined ? { id: message.id, error: { code: -32600, message: `no rollout found for ${message.method}` } } : { id: message.id, result });
});
input.on("close", () => process.exit(0));
