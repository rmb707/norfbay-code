// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { LiveNews } from "../liveNews";
import type { ProjectTreeNode, SubagentLane, ThreadTreeNode, TimelineItem } from "../types";

const lane = (id: string, status: string, activity_detail: string) => ({ id, status, activity_detail, agent_role: "scout" }) as SubagentLane;
const thread = (id: string, more: Partial<ThreadTreeNode> = {}, own: object = {}) =>
  ({ thread: { id, kind: "task", ...own }, live_status: "idle", lanes: [], ...more }) as unknown as ThreadTreeNode;
const list = (...threads: ThreadTreeNode[]) => [
  { project: { id: "p", workspace_root: "/p" }, threads, active_threads: 0, running_lanes: 0 } as unknown as ProjectTreeNode,
  { project: { id: "q", workspace_root: "/q" }, threads: [thread("other")], active_threads: 0 } as unknown as ProjectTreeNode,
];
const byHelpers = { live_status: "working", live_detail: "Thinking…", live_from_helpers: true } as const;

test("a helper's step shows on it and on a thread that does nothing itself", () => {
  const news = new LiveNews();
  const nodes = list(thread("t", { ...byHelpers, lanes: [lane("a", "running", "Thinking…"), lane("b", "running", "Writing reply…")] }));
  news.helper("a", 1, "Reading a file");
  news.helper("b", 2, "Running tests");
  const [node, untouched] = news.nodes(nodes, 0);
  expect(node.threads[0].lanes.map((l) => l.activity_detail)).toEqual(["Reading a file", "Running tests"]);
  expect(node.threads[0].live_detail).toBe("Reading a file");
  expect(untouched).toBe(nodes[1]);
});

test("a thread keeps its own words while its helpers work, also when both say the same", () => {
  const news = new LiveNews();
  const nodes = list(thread("t", { live_status: "working", live_detail: "Thinking…", lanes: [lane("a", "running", "Thinking…")] }));
  news.helper("a", 1, "Reading a file");
  expect(news.nodes(nodes, 0)[0].threads[0].live_detail).toBe("Thinking…");
  // Its reply ends, and the helper goes on.
  news.thread("t", 2, null, null);
  expect(news.nodes(nodes, 0)[0].threads[0]).toMatchObject({ live_status: "working", live_detail: "Reading a file", live_from_helpers: true });
  // A question of its own comes before that.
  news.thread("t", 3, "input", "Needs your input");
  expect(news.nodes(nodes, 0)[0].threads[0]).toMatchObject({ live_status: "input", live_detail: "Needs your input", live_from_helpers: false });
});

test("the number of threads at work follows", () => {
  const news = new LiveNews();
  news.thread("t", 1, "working", "Thinking…");
  const [node] = news.nodes(list(thread("t"), thread("u")), 0);
  expect(node.active_threads).toBe(1);
  news.thread("t", 2, null, null);
  expect(news.nodes([node], 1)[0].active_threads).toBe(0);
});

test("an answer that was asked for before an event gets it on top, a later one is right by itself", () => {
  const news = new LiveNews();
  news.thread("t", 5, "working", "Reading a file");
  news.helper("a", 6, "Running tests");
  const answer = list(thread("t", { live_status: "working", live_detail: "Thinking…", lanes: [lane("a", "running", "Thinking…")] }));
  const [before] = news.nodes(answer, 4);
  expect([before.threads[0].live_detail, before.threads[0].lanes[0].activity_detail]).toEqual(["Reading a file", "Running tests"]);
  expect(news.nodes(answer, 7)).toBe(answer);
  expect(news.state(answer[0].threads[0], 7)).toBe(answer[0].threads[0]);
});

test("a helper that ended keeps how it ended", () => {
  const news = new LiveNews();
  news.helper("a", 1, "Running tests");
  const ended = [lane("a", "completed", "Completed · 45 tok")];
  expect(news.lanes(ended, 0)).toBe(ended);
});

test("only the first word of a helper since it began asks for the list", () => {
  const news = new LiveNews();
  expect(news.helper("a", 1, "Thinking…")).toBe(false);
  expect(news.helper("a", 2, "Running tests")).toBe(true);
  news.forgetHelper("a");
  expect(news.helper("a", 3, "Thinking…")).toBe(false);
});

test("the last of many events in one burst is what shows", () => {
  const news = new LiveNews();
  const nodes = list(thread("t", { ...byHelpers, lanes: [lane("a", "running", "Thinking…")] }));
  for (let i = 1; i <= 20; i++) news.helper("a", i, `Step ${i}`);
  expect(news.nodes(nodes, 0)[0].threads[0]).toMatchObject({ live_detail: "Step 20", lanes: [{ activity_detail: "Step 20" }] });
});

test("changed lines go to the thread with that folder, and in a shared one to the main thread or to nobody", () => {
  const lines = { lines_added: 7, lines_deleted: 2, changed_files: 1 };
  const added = (news: LiveNews, ...threads: ThreadTreeNode[]) => news.nodes(list(...threads), 0)[0].threads.map((tn) => tn.lines_added ?? 0);
  const own = new LiveNews();
  own.folder("/copy", 1, lines);
  expect(added(own, thread("t", {}, { worktree_path: "/copy" }), thread("u"))).toEqual([7, 0]);
  const shared = new LiveNews();
  shared.folder("/p", 1, lines);
  expect(added(shared, thread("t", {}, { worktree_path: "/copy" }), thread("u"))).toEqual([0, 7]);
  expect(added(shared, thread("t"), thread("u"))).toEqual([0, 0]);
  expect(added(shared, thread("t"), thread("m", {}, { kind: "master" }))).toEqual([0, 7]);
});

test("news that changes nothing draws nothing", () => {
  const news = new LiveNews();
  news.thread("t", 1, null, null);
  news.folder("/p", 2, { lines_added: 0, lines_deleted: 0, changed_files: 0 });
  const nodes = list(thread("t"));
  expect(news.nodes(nodes, 0)).toBe(nodes);
});

const message = (id: string, minute: number, content = id) => ({ id, role: "assistant", content, created_at: `2026-01-01T10:0${minute}:00Z` }) as TimelineItem;
const ids = (items: TimelineItem[]) => items.map((item) => item.id);

test("an answer on its way doesn't lose the messages saved meanwhile, nor bring back one that was taken back", () => {
  const news = new LiveNews();
  const answer = [message("a", 1), message("queued", 3), message("d", 4)];
  news.message("t", "b", 5, message("b", 2));
  news.message("t", "queued", 6, null);
  news.message("other", "x", 7, message("x", 5));
  expect(ids(news.timeline("t", answer, 4))).toEqual(["a", "b", "d"]);
  expect(ids(news.timeline("t", answer, 5))).toEqual(["a", "d"]);
  // One that was asked for later is right by itself.
  expect(news.timeline("t", answer, 7)).toBe(answer);
  expect(ids(news.timeline("t", [message("a", 1), message("b", 2)], 4))).toEqual(["a", "b"]);
});

test("only the last messages are kept", () => {
  const news = new LiveNews();
  for (let i = 1; i <= 101; i++) news.message("t", `m${i}`, i, message(`m${i}`, 1));
  expect(news.timeline("t", [], 0).length).toBe(100);
  expect(ids(news.timeline("t", [], 0))).not.toContain("m1");
});
