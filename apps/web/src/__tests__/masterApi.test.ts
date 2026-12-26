// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterAll, describe, expect, test } from "bun:test";
import { FIXED } from "../keyboard/fixed";
import { retryThread } from "../masterApi";
import type { TimelineItem } from "../types";

const page = globalThis as unknown as { window: unknown };
const before = { window: page.window, fetch: globalThis.fetch };
page.window = { location: { protocol: "http:", hostname: "127.0.0.1" } };
afterAll(() => {
  page.window = before.window;
  globalThis.fetch = before.fetch;
});

const item = (id: number, role: string, content: string, meta: object = {}) => ({ id: String(id), role, content, metadata_json: JSON.stringify(meta) }) as TimelineItem;
const failed = (id: number) => item(id, "assistant", "⚠ No room", { failure: { cause: "overloaded" } });

/** What a thread with this conversation is sent when it tries again. The server gives it out in pages, the newest first. */
async function sentAgain(timeline: TimelineItem[]) {
  const sent: unknown[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), "http://nb");
    if (init?.method === "POST") {
      sent.push(JSON.parse(String(init.body)));
      return Response.json({ ok: true });
    }
    const end = [...url.searchParams.values()].map((value) => timeline.findIndex((one) => one.id === value)).find((at) => at >= 0) ?? timeline.length;
    const from = Math.max(0, end - Number(url.searchParams.get("limit")));
    return Response.json({ thread: { id: "t" }, timeline: timeline.slice(from, end), has_more: from > 0 });
  }) as typeof fetch;
  await retryThread("t");
  return sent;
}

describe("a thread that failed gets its message again", () => {
  test("and never a line of NB Code", async () => {
    for (const kind of ["try_again", "update_resume", "room_resume", "helpers_resume", "goal_check", "background_task"]) {
      expect(await sentAgain([item(1, "user", "Build it"), item(2, "user", "The work goes on.", { kind }), failed(3)])).toEqual([{ content: "Build it", by_agent: false }]);
    }
    const aside = [item(2, "user", "@tester Look", { kind: "agent_call", calls: ["l"] }), item(3, "user", "/remember Use bun", { kind: "remember" })];
    expect(await sentAgain([item(1, "user", "Build it"), ...aside, failed(4)])).toEqual([{ content: "Build it", by_agent: false }]);
  });

  test("however long ago it was", async () => {
    const steps = Array.from({ length: 170 }, (_, i) => item(i + 2, "tool", "…"));
    expect(await sentAgain([item(1, "user", "Build it"), ...steps, failed(500)])).toEqual([{ content: "Build it", by_agent: false }]);
  });

  test("as the words of the thread that wrote it", async () => {
    const content = "[From [@Online shop](nb-thread://boss)]: Build the cart";
    expect(await sentAgain([item(1, "user", content), failed(2)])).toEqual([{ content, by_agent: true }]);
    const both = `${content}\n\n[From the person]: in blue`;
    expect(await sentAgain([item(1, "user", both), failed(2)])).toEqual([{ content: both, by_agent: false }]);
  });

  test("with its pictures and files", async () => {
    const content = "Like this\n\n![shot.png](/home/sam/shot.png)\n\nAttached file: `list.csv` (`/home/sam/list.csv`)";
    expect(await sentAgain([item(1, "user", content), item(2, "user", "Tried again", { kind: "try_again" }), failed(3)])).toEqual([{ content, by_agent: false }]);
  });

  test("with all that the agent got of a pull request, which isn't the person's own", async () => {
    const pull = item(1, "user", "Pull request #4", { kind: "pull_request", sent: "Pull request #4\n\nThe tests fail on Linux." });
    expect(await sentAgain([pull, failed(2)])).toEqual([{ content: "Pull request #4\n\nThe tests fail on Linux.", by_agent: true }]);
  });

  test("or says that there is none", async () => {
    await expect(sentAgain([failed(1)])).rejects.toThrow("no message");
  });
});

test("the key for the next thread that needs the person is in the list of shortcuts", () => {
  expect(FIXED.some((row) => row.keys === "⌥J")).toBe(true);
});
