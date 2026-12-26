// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { applyEvent, partialTurn, allThoughts, saidNotes } from "../liveTurn";
import { writtenByPerson } from "../threadTimeline";
import type { StreamEvent, TimelineItem } from "../types";
import { classifyTool, countOlder, describeSteps, isWentOn, rowsOf, type StepKind, type WorkToolStep } from "../workLog";

const step = (name: string, args: object = {}, more: Partial<WorkToolStep> = {}): WorkToolStep => ({ id: name, name, arguments: JSON.stringify(args), ...more });

// The daemon has the same table in work_log.rs.
const TABLE: [string, object, StepKind][] = [
  ["Bash", { command: "npm test" }, "command"],
  ["run_command", { command: "ls" }, "command"],
  ["edit_file", { file_path: "/p/a.ts" }, "edit"],
  ["apply_patch", {}, "edit"],
  ["Read", { file_path: "/p/a.ts" }, "read"],
  ["Grep", { pattern: "x" }, "search"],
  ["WebFetch", { url: "https://example.com" }, "web"],
  ["web_search", { query: "x" }, "web"],
  ["TodoWrite", {}, "other"],
  ["image_generator", {}, "other"],
  ["mcp__nb-code__nb_spawn_subagent", {}, "other"],
  ["mcp__github__read_issue", {}, "mcp"],
  ["mcp__db__execute_sql", { query: "select 1" }, "mcp"],
  ["mcp__ci__run_command", { command: "x" }, "mcp"],
  ["mcp__nb-code__nb_secret_run", { command: "x" }, "mcp"],
  ["mcp__repowise__search_codebase", { query: "x" }, "mcp"],
  ["nb_status", {}, "mcp"],
  ["computer_observe", {}, "mcp"],
  ["call_mcp_tool", {}, "mcp"],
  ["computer_open", { url: "http://localhost" }, "browser"],
  ["mcp__nb-code__computer_act", { session_id: "brw_1", action: "scroll" }, "browser"],
  ["mcp__nb-code__computer_act", { state_id: "st_1", action: "scroll" }, "mcp"],
  ["mcp__nb-code__preview_act", {}, "browser"],
  ["mcp__playwright__browser_click", {}, "browser"],
  ["mcp__files__read_file", { path: "/p/a.txt" }, "read"],
  ["mcp__files__write_file", { path: "/p/a.txt" }, "edit"],
];

test("tools are sorted by whose they are, then by what they do", () => {
  for (const [name, args, kind] of TABLE) expect([name, classifyTool(step(name, args))]).toEqual([name, kind]);
  expect(classifyTool(step("nb_status", {}, { kind: "execute" }))).toBe("mcp");
});

test("calls of connected tools are never told as commands", () => {
  const steps = [
    ...Array.from({ length: 3 }, () => step("Bash", { command: "ls" })),
    step("Edit", { file_path: "/p/a.ts" }),
    ...Array.from({ length: 25 }, () => step("mcp__nb-code__nb_action_run", { command: "test" })),
    step("mcp__nb-code__computer_open"),
    step("mcp__nb-code__preview_act"),
  ];
  const words = "Ran 3 commands, made 1 edit, took 2 browser steps, made 25 MCP calls";
  expect(describeSteps({ older: "", steps })).toBe(words);
  const older = countOlder({ older: "", steps: [...steps, ...Array.from({ length: 120 }, () => step("TodoWrite"))] }).older;
  expect(older).toBe(`ccce${"m".repeat(25)}bb`);
  expect(describeSteps({ older, steps: [] })).toBe(words);
});

test("reasoning that arrives in pieces is one text, apart from what was said", () => {
  const events: StreamEvent[] = [
    { type: "reasoning_delta", text: "First I " },
    { type: "reasoning_delta", text: "look." },
    { type: "note", text: "First I look.", thought: true },
    { type: "tool_call", id: "1", name: "Bash", arguments: "{}" },
    { type: "text_delta", text: "Now the tests." },
    { type: "note", text: "Now the tests." },
    { type: "reasoning_delta", text: "Then I " },
    { type: "reasoning_delta", text: "check." },
    { type: "note", text: "Then I check.", thought: true },
    { type: "tool_call", id: "2", name: "Bash", arguments: "{}" },
    { type: "reasoning_delta", text: "Nearly " },
    { type: "reasoning_delta", text: "done." },
  ];
  const turn = events.reduce(applyEvent, partialTurn("a"));
  expect(allThoughts(turn.notes, turn.reasoning)).toBe("First I look.\n\nThen I check.\n\nNearly done.");
  expect(saidNotes(turn.notes).map((note) => note.text)).toEqual(["Now the tests."]);
});

test("more reasoning leaves the notes and steps as they are, so the live log isn't built again", () => {
  const before = applyEvent(partialTurn("a"), { type: "note", text: "Now the tests." });
  const after = applyEvent(before, { type: "reasoning_delta", text: "Then I check." });
  expect(after.reasoning).toBe("Then I check.");
  expect(after.notes).toBe(before.notes);
  expect(after.tools).toBe(before.tools);
});

test("a lost connection after which the work went on is one line", () => {
  const item = (id: string, role: string, content: string, meta: object) => ({ id, role, content, metadata_json: JSON.stringify(meta) }) as TimelineItem;
  const lost = [
    item("1", "user", "Build it", {}),
    item("2", "assistant", "⚠ The connection to Boat was lost.", { error: { cause: "connection_lost" } }),
    item("3", "epoch_divider", "The work goes on by itself once the connection is back.", { kind: "connection_checkpoint" }),
  ];
  expect(rowsOf(lost).map((row) => row.item.id)).toEqual(["1", "2", "3"]);
  const back = item("4", "user", "The connection is back. The work goes on.", { kind: "connection_resume" });
  expect(rowsOf([...lost, back]).map((row) => row.item.id)).toEqual(["1", "4"]);

  const full = [
    item("1", "user", "Build it", {}),
    item("2", "assistant", "⚠ The conversation got too long for the model.", { failure: { cause: "makes_room" } }),
    item("3", "epoch_divider", "The conversation got too long for the model. Its older part is summed up, then the work goes on.", { kind: "room_checkpoint" }),
  ];
  expect(rowsOf(full).map((row) => row.item.id)).toEqual(["1", "3"]);
  const roomy = item("4", "user", "Older messages are summed up to make room. The work goes on.", { kind: "room_resume" });
  expect(rowsOf([...full, roomy]).map((row) => row.item.id)).toEqual(["1", "4"]);
});

test("what NB Code says when helpers have ended isn't a message of the person", () => {
  const ended = { role: "user", content: "2 helpers have ended.", metadata_json: '{"kind":"helpers_resume","lane_ids":["a","b"]}' } as TimelineItem;
  expect([isWentOn(ended), writtenByPerson(ended)]).toEqual([true, false]);
  const again = { role: "user", content: "Tried again", metadata_json: '{"kind":"try_again"}' } as TimelineItem;
  expect([isWentOn(again), writtenByPerson(again)]).toEqual([true, false]);
});
