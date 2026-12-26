// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { landingThread, latestThread, parseDeepLink } from "../deepLinks";
import { applyEvent, partialTurn, turnOnScreen, type StreamingTurn } from "../liveTurn";
import type { ActiveRunSnapshot, StreamEvent, ThreadTreeNode } from "../types";

const node = (id: string, updated_at: string) => ({ thread: { id, updated_at }, live_status: "idle", lanes: [] }) as unknown as ThreadTreeNode;
const run = (thread_id: string, text: string) => ({ thread_id, started_at_ms: 1, provider_id: "p", model: "m", text }) as unknown as ActiveRunSnapshot;

test("a link to a project leads to the thread something happened in last", () => {
  expect(parseDeepLink("?project=p1")).toMatchObject({ projectId: "p1", threadId: null });
  expect(latestThread([node("a", "2026-01-01T00:00:00Z"), node("b", "2026-01-03T00:00:00Z"), node("c", "2026-01-02T00:00:00Z")])?.id).toBe("b");
  expect(latestThread([])).toBeUndefined();
  expect(latestThread(undefined)).toBeUndefined();
});

test("a thread that was just settled or archived isn't the latest one", () => {
  const put = (id: string, updated_at: string, status: string) => ({ ...node(id, updated_at), thread: { id, updated_at, status } }) as unknown as ThreadTreeNode;
  const open = put("open", "2026-01-01T00:00:00Z", "active");
  const settled = put("settled", "2026-01-03T00:00:00Z", "completed");
  expect(latestThread([open, settled, put("archived", "2026-01-04T00:00:00Z", "archived")])?.id).toBe("open");
  // Its reply may still be unread.
  expect(latestThread([open, { ...settled, live_status: "done" }])?.id).toBe("open");
  expect(latestThread([settled])).toBeUndefined();
});

test("a project opens at its start page while words typed there wait, and else at one thread", () => {
  const threads = [node("a", "2026-01-01T00:00:00Z"), node("b", "2026-01-03T00:00:00Z")];
  expect(landingThread(threads, true)).toBeUndefined();
  expect(landingThread(threads, false)?.id).toBe("b");
  expect(landingThread([], false)).toBeUndefined();
});

test("a turn is only on screen in its own thread", () => {
  const turn: StreamingTurn = { ...partialTurn("b"), partial: false, text: "From b" };
  expect(turnOnScreen("b", turn, null)?.text).toBe("From b");
  expect(turnOnScreen("a", turn, null)).toBeNull();
  expect(turnOnScreen(null, turn, null)).toBeNull();
  expect(turnOnScreen("a", null, run("b", "From b"))).toBeNull();
  expect(turnOnScreen(null, null, run("b", "From b"))).toBeNull();
  expect(turnOnScreen("a", turn, run("a", "From a"))?.text).toBe("From a");
});

test("every kind of event stays in the turn of its thread", () => {
  const events: StreamEvent[] = [
    { type: "reasoning_delta", text: "Thinking of b" },
    { type: "text_delta", text: "Answer of b" },
    { type: "tool_call", id: "t1", name: "Bash", arguments: "{}" },
    { type: "plan_update", entries: [{ content: "Plan of b", status: "pending" }] },
    { type: "user_input_required", request_id: "q", question: "Question of b?" } as StreamEvent,
    { type: "error", code: "x", message: "Error of b" } as StreamEvent,
  ];
  const b = events.reduce(applyEvent, partialTurn("b"));
  expect(b.threadId).toBe("b");
  expect(turnOnScreen("a", b, null)).toBeNull();
  expect(turnOnScreen("a", { ...partialTurn("a"), partial: false }, null)).toMatchObject({ reasoning: "", text: "", tools: [], plan: [] });
  expect(turnOnScreen("b", b, null)).toMatchObject({ reasoning: "Thinking of b", text: "Answer of b" });
});
