// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { ApiError } from "../api";
import { threadAsKept, treeAsKept } from "../keptState";
import { arrived, dropUnsent, isUnanswered, sendOrKeep, startOutbox, waiting, type Message, type Once, type Unsent } from "../outbox";
import type { ProjectTreeNode, ThreadStatePayload } from "../types";

const page = globalThis as unknown as Record<string, unknown>;
const before = { window: page.window, localStorage: page.localStorage, sessionStorage: page.sessionStorage };
let saved: Map<string, string>;
let room = true;
let outbox: ReturnType<typeof startOutbox> | null = null;

beforeEach(() => {
  saved = new Map();
  room = true;
  page.localStorage = {
    getItem: (key: string) => saved.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (!room) throw new DOMException("full", "QuotaExceededError");
      saved.set(key, value);
    },
    removeItem: (key: string) => saved.delete(key),
  };
  const tab = new Map<string, string>();
  page.sessionStorage = { getItem: (key: string) => tab.get(key) ?? null, setItem: (key: string, value: string) => tab.set(key, value) };
  page.window = Object.assign(new EventTarget(), { setTimeout, clearTimeout, location: { protocol: "http:", hostname: "127.0.0.1" } });
});
afterEach(() => {
  outbox?.stop();
  outbox = null;
  Object.assign(page, before);
});

const message = (content: string, threadId = "one"): Message => ({ threadId, projectId: "p", how: "send", content, route: {} });
const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
const gone = new TypeError("Failed to fetch");
const texts = () => waiting().map((one) => one.content);

/** NB Code as the outbox sees it. */
function there() {
  const nb = {
    connected: true,
    got: [] as string[],
    names: [] as string[],
    refused: [] as string[],
    refuses: "",
    take: async (content: string, { once }: Once) => {
      nb.names.push(once);
      if (!nb.connected) throw gone;
      if (content === nb.refuses) throw new ApiError("This thread is gone", 404, false);
      nb.got.push(content);
      return "taken";
    },
    say: (content: string, threadId?: string) => sendOrKeep(message(content, threadId), (once) => nb.take(content, once)),
  };
  outbox = startOutbox(async (one: Unsent, once) => void (await nb.take(one.content, once)), (one) => nb.refused.push(one.content));
  return nb;
}

describe("a stop", () => {
  test("waits for the messages on their way to its thread, and only for those", async () => {
    let answer = () => {};
    const slow = (threadId: string) => sendOrKeep(message("a", threadId), () => new Promise<void>((resolve) => { answer = resolve; }));
    await arrived("one");
    const sending = slow("one");
    let isThere = false;
    const waits = arrived("one").then(() => { isThere = true; });
    await arrived("two");
    await settle();
    expect(isThere).toBe(false);
    answer();
    await sending;
    await waits;
    expect(isThere).toBe(true);
  });

  test("waits for all that go out one after the other, but not for one that finds no connection", async () => {
    const nb = there();
    nb.connected = false;
    await nb.say("a");
    await nb.say("b");
    await settle();
    await arrived("one");
    expect(nb.got).toEqual([]);
    nb.connected = true;
    outbox!.now();
    await arrived("one");
    expect(nb.got).toEqual(["a", "b"]);
  });
});

describe("messages without a connection", () => {
  test("go out in their order once it is back, each of them once and under its own name", async () => {
    const nb = there();
    nb.connected = false;
    expect([await nb.say("a"), await nb.say("b"), await nb.say("c")]).toEqual([null, null, null]);
    await settle();
    expect(texts()).toEqual(["a", "b", "c"]);
    nb.connected = true;
    outbox!.now();
    outbox!.now();
    await settle();
    expect(nb.got).toEqual(["a", "b", "c"]);
    expect(texts()).toEqual([]);
    expect(saved.size).toBe(0);
    expect(new Set(nb.names).size).toBe(3);
  });

  test("nothing goes on once it is stopped, also when a message was on its way", async () => {
    const timers = new Set<unknown>();
    Object.assign(page.window as object, {
      setTimeout: (run: () => void, ms: number) => {
        const timer = setTimeout(() => (timers.delete(timer), run()), ms);
        timers.add(timer);
        return timer;
      },
      clearTimeout: (timer: number) => (timers.delete(timer), clearTimeout(timer)),
    });
    const nb = there();
    nb.connected = false;
    await nb.say("a");
    await nb.say("b");
    await settle();
    outbox!.now();
    outbox!.stop();
    await settle();
    expect(texts()).toEqual(["a", "b"]);
    expect(timers.size).toBe(0);
  });

  test("a message is kept before it is sent, and those after it wait their turn", async () => {
    const nb = there();
    let answer = (_: string) => {};
    const sending = sendOrKeep(message("a"), () => new Promise<string>((resolve) => { answer = resolve; }));
    expect(JSON.parse(saved.get("nb-code-outbox")!)).toMatchObject([{ content: "a" }]);
    expect(texts()).toEqual([]); // The thread itself shows it.
    expect(await nb.say("b")).toBe(null);
    expect(await nb.say("elsewhere", "two")).toBe("taken");
    await settle();
    expect(texts()).toEqual(["b"]);
    answer("taken");
    expect(await sending).toBe("taken");
    await settle();
    expect([nb.got, texts(), saved.size]).toEqual([["elsewhere", "b"], [], 0]);
  });

  test("one that is refused goes back to its writer and holds up nobody", async () => {
    const nb = there();
    nb.refuses = "a";
    expect(nb.say("a")).rejects.toThrow("gone");
    await settle();
    expect([texts(), nb.refused]).toEqual([[], []]);
    nb.connected = false;
    await nb.say("a");
    await nb.say("b");
    nb.connected = true;
    outbox!.now();
    await settle();
    expect([nb.got, nb.refused]).toEqual([["b"], ["a"]]);
  });

  test("one that is on its way can't be taken out, and one that was tried says so", async () => {
    let end = (_: unknown) => {};
    const sending = sendOrKeep(message("a"), () => new Promise((_, reject) => { end = reject; }));
    const { id } = JSON.parse(saved.get("nb-code-outbox")!)[0];
    expect(dropUnsent(id)).toBe(false);
    end(gone);
    expect(await sending).toBe(null);
    expect(waiting()).toMatchObject([{ content: "a", tried: true, sending: false }]);
    expect([dropUnsent(id), dropUnsent(id), texts()]).toEqual([true, false, []]);
  });

  test("another window leaves a message alone while it is being sent, and takes it up later", async () => {
    const one = { ...message("a"), id: "message-a", at: Date.now(), tab: "another", until: Date.now() + 60_000 };
    saved.set("nb-code-outbox", JSON.stringify([one]));
    const nb = there();
    await settle();
    expect([nb.got, texts()]).toEqual([[], []]);
    saved.set("nb-code-outbox", JSON.stringify([{ ...one, until: Date.now() - 1 }]));
    outbox!.now();
    await settle();
    expect([nb.got, nb.names, texts()]).toEqual([["a"], ["message-a"], []]);
  });

  test("one that NB Code would no longer know goes back to its writer", async () => {
    const old = { ...message("a"), id: "message-a", at: Date.now() - 11 * 24 * 60 * 60 * 1000, tab: "another", until: 0 };
    saved.set("nb-code-outbox", JSON.stringify([old]));
    const nb = there();
    await settle();
    expect([nb.got, nb.refused, texts()]).toEqual([[], ["a"], []]);
  });

  test("they stay when the browser has no room for them", async () => {
    const nb = there();
    nb.connected = false;
    await nb.say("a");
    room = false;
    await nb.say("b");
    expect(waiting().map((one) => [one.content, one.unsaved])).toEqual([["a", false], ["b", true]]);
    saved.delete("nb-code-outbox"); // Another window sent the first one.
    expect(texts()).toEqual(["b"]);
    nb.connected = true;
    outbox!.now();
    await settle();
    expect(nb.got).toEqual(["b"]);
  });

  test("an older NB Code would take it twice, so a person sends it again", async () => {
    const nb = there();
    outbox!.stop();
    let takesOnce = false;
    outbox = startOutbox(async (one, once) => void (await nb.take(one.content, once)), (one) => nb.refused.push(one.content), () => takesOnce);
    nb.connected = false;
    await nb.say("a");
    nb.connected = true;
    outbox.now();
    await settle();
    expect([nb.got, waiting().map((one) => one.held)]).toEqual([[], [true]]);
    outbox.now("another");
    await settle();
    expect(nb.got).toEqual([]);
    outbox.now("one");
    await settle();
    expect([nb.got, texts()]).toEqual([["a"], []]);

    // Asked once, for those that waited then.
    outbox.now("one");
    nb.connected = false;
    await nb.say("b");
    nb.connected = true;
    outbox.now();
    await settle();
    expect(nb.got).toEqual(["a"]);
    [nb.connected, takesOnce] = [true, true];
    outbox.now();
    await settle();
    expect(nb.got).toEqual(["a", "b"]);
  });

  test("a pane beside it leaves alone what this window is sending", async () => {
    const nb = there();
    let arrives = () => {};
    const slow = sendOrKeep(message("a"), () => new Promise((resolve) => (arrives = () => resolve("taken"))));
    const main = page.window as Record<string, unknown>;
    page.window = Object.assign(new EventTarget(), { setTimeout, clearTimeout, location: main.location, parent: main, name: "" });
    expect(waiting()).toEqual([]);
    expect(dropUnsent(JSON.parse(saved.get("nb-code-outbox")!)[0].id)).toBe(false);
    page.window = main;
    arrives();
    await slow;
    expect([nb.got, texts()]).toEqual([[], []]);
  });

  test("only silence counts as no answer", () => {
    expect([gone, new DOMException("late", "TimeoutError"), new ApiError("", 502, false)].map(isUnanswered)).toEqual([true, true, true]);
    expect([new ApiError("", 400, false), new ApiError("", 500, false), new Error("broken")].map(isUnanswered)).toEqual([false, false, false]);
  });
});

test("what is shown from an earlier visit doesn't claim that anything runs or waits", () => {
  const thread = { thread: { id: "t" }, live_status: "approval", live_detail: "Bash", left_running: ["build"], goes_on: true, lanes: [{ status: "running" }] };
  const [node] = treeAsKept([{ project: { id: "p" }, threads: [thread], running_lanes: 1, active_threads: 1, open_findings: 2 } as unknown as ProjectTreeNode]);
  expect([node.active_threads, node.running_lanes, node.open_findings]).toEqual([0, 0, 2]);
  expect(node.threads[0]).toMatchObject({ thread: { id: "t" }, live_status: "idle", live_detail: null, left_running: [], goes_on: false, lanes: [] });
  const state = { thread: { id: "t" }, timeline: [{ id: "m" }], active_run: {}, background: [{}], approvals: [{}], queued_thoughts: [{}], lanes: [{}] };
  expect(threadAsKept(state as unknown as ThreadStatePayload)).toMatchObject({ timeline: [{ id: "m" }], active_run: null, background: [], approvals: [], queued_thoughts: [], lanes: [] });
});
