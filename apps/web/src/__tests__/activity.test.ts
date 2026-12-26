// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { isRunning, liveActivity, needsYou, runningThreads, threadStatus, topStatus, waitingWords } from "../threadStatus";
import { writtenByPerson } from "../threadTimeline";
import type { LiveActivityItem, ProjectTreeNode, ThreadLiveStatus, ThreadTreeNode, TimelineItem } from "../types";

// The sidebar asks once, while it loads, what kind of screen this is.
Object.assign(globalThis, {
  window: { matchMedia: () => ({ matches: false }), addEventListener() {} },
  document: { addEventListener() {} },
});
const { inTriage, projectThreads } = await import("../components/SidebarProject");

const thread = (id: string, live_status: ThreadLiveStatus, more: object = {}): ThreadTreeNode =>
  ({ thread: { id, title: id, kind: "task", status: "active", updated_at: "", ...more }, live_status, lanes: [] }) as unknown as ThreadTreeNode;
const project = (id: string, threads: ThreadTreeNode[]) => ({ project: { id, title: id, workspace_root: `/p/${id}` }, threads }) as unknown as ProjectTreeNode;
const item = (kind: LiveActivityItem["kind"], id: string, status: string) => ({ kind, id, status, title: id }) as LiveActivityItem;

const tree = [
  project("one", [
    ...Array.from({ length: 21 }, (_, i) => thread(`w${i}`, "working")),
    thread("asks-midway", "input"),
    thread("asked-last", "input"),
    thread("unread", "done"),
    thread("idle", "idle"),
  ]),
  project("two", [
    thread("put-off", "working", { snoozed_until: "finished" }),
    thread("approval-midway", "approval"),
    thread("approval-after", "approval"),
    thread("failed", "error"),
    thread("helper-only", "idle"),
    thread("w-last-1", "working"),
    thread("w-last-2", "working"),
  ]),
];
/** As the daemon gives them: threads with a turn under way, and everything in its list of live things. */
const open = [...Array.from({ length: 21 }, (_, i) => `w${i}`), "asks-midway", "put-off", "approval-midway", "w-last-1", "w-last-2"];
const live = [
  ...tree.flatMap((node) => node.threads.filter((tn) => tn.live_status !== "idle").map((tn) => item("thread", tn.thread.id, tn.live_status))),
  item("subagent", "lane-1", "running"),
  ...Array.from({ length: 5 }, (_, i) => item("browser", `b${i}`, "working")),
];

test("the sidebar, the header and the daemon count the same running threads", () => {
  const running = runningThreads(tree, open);
  const header = liveActivity(running, live);
  const listed = tree.flatMap((node) => projectThreads(node, { triage: "running", words: [], openTurns: open }));
  expect(open.length).toBe(26);
  expect(running.length).toBe(open.length);
  expect(header.threads).toBe(open.length);
  expect(listed.map((tn) => tn.thread.id).sort()).toEqual([...open].sort());
});

test("browsers and helpers are counted apart from threads", () => {
  const { threads, agents, browsers, waiting, shown } = liveActivity(runningThreads(tree, open), live);
  expect({ threads, agents, browsers }).toEqual({ threads: 26, agents: 1, browsers: 5 });
  expect(waiting.map(({ id }) => id).sort()).toEqual(["approval-after", "approval-midway", "asked-last", "asks-midway"]);
  expect(shown.some(({ id }) => id === "unread" || id === "failed")).toBe(false);
  expect(liveActivity([], live.filter(({ kind }) => kind === "browser"))).toMatchObject({ threads: 0, browsers: 5 });
});

test("a thread that just ended doesn't count, also while the daemon's list is older", () => {
  expect(runningThreads([project("one", [thread("ended", "done"), thread("read", "idle")])], ["ended", "read"])).toEqual([]);
  expect(inTriage(thread("x", "working"), "running")).toBe(true);
});

test("the header says how many wait, with a dot only behind another number", () => {
  const onlyWaiting = liveActivity([], live.filter(({ id }) => id === "asked-last" || id === "approval-after"));
  expect(onlyWaiting).toMatchObject({ threads: 0, agents: 0, browsers: 0 });
  expect(waitingWords(onlyWaiting.waiting.length, false, false)).toBe("2 waiting");
  expect(waitingWords(onlyWaiting.waiting.length, false, true)).toBe("2");
  expect(waitingWords(2, true, false)).toBe("· 2 waiting");
  expect(waitingWords(2, true, true)).toBe("");
  expect(waitingWords(0, false, true)).toBe("");
});

test("a thread that tries again by itself asks nothing of the person", () => {
  const waits = thread("refused", "waiting");
  expect(threadStatus(waits)).toBe("waiting");
  expect(needsYou(threadStatus(waits))).toBe(false);
  expect(isRunning(waits)).toBe(false);
  expect(topStatus([waits, thread("failed", "error")])?.status).toBe("error");
  expect(topStatus([waits])).toEqual({ status: "waiting", count: 1 });
  const line = (kind?: string) => ({ role: "user", metadata_json: JSON.stringify({ kind }) }) as TimelineItem;
  expect(writtenByPerson(line("try_again"))).toBe(false);
  expect(writtenByPerson(line())).toBe(true);
});

test("a check-in needs nobody, and counts as running while its work goes on", () => {
  const update = (id: string, goes_on: boolean) => ({ ...thread(id, "update"), goes_on });
  const nodes = [project("one", [update("waits", true), update("reported", false), thread("unread", "done"), { ...thread("read", "idle"), goes_on: true }])];
  const shown = (triage: "needs_me" | "running") => projectThreads(nodes[0], { triage, words: [] }).map((tn) => tn.thread.id);
  expect(shown("needs_me")).toEqual(["unread"]);
  expect(shown("running")).toEqual(["waits", "read"]);
  expect(liveActivity(runningThreads(nodes), [item("thread", "waits", "working"), item("thread", "reported", "update")]).waiting).toEqual([]);
});

test("a question, an approval and an error need the person, whatever else goes on", () => {
  const all = (["input", "approval", "attention", "error"] as const).map((status) => ({ ...thread(status, status), goes_on: true }));
  const helper = { ...thread("helper", "update"), goes_on: true, lanes: [{ status: "awaiting_approval" }] } as unknown as ThreadTreeNode;
  const shown = projectThreads(project("one", [...all, helper]), { triage: "needs_me", words: [] });
  expect(shown.map((tn) => tn.thread.id)).toEqual(["input", "approval", "attention", "error", "helper"]);
});
