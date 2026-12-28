// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import {
  askedByLed, betweenUs, branches, broadcastTargets, byHeadroom, byWork, counts, feedItems, flowLines, inPlace, isNews, kept, leads, ledLine, needsOf, nextNeed, sorted,
  underLeaders, underRow, underTheirLeader, within, type ThreadBranch,
} from "../led";
import { headroomFromPlans } from "../masterApi";
import type { Plan } from "../usage/usage";
import type { ApprovalRequest, ProjectTreeNode, ProviderHeadroom, SubagentLane, ThreadTreeNode, TimelineItem } from "../types";

const thread = (id: string, led_by: string | null = null, more: Partial<ThreadTreeNode> & { pinned?: number; status?: string } = {}) => {
  const { pinned = null, status = "active", ...rest } = more;
  return { live_status: "idle", lanes: [], thread: { id, title: id, project_id: "p", kind: "task", status, led_by, pinned, updated_at: `2030-01-01T00:00:0${id.length}Z` }, ...rest } as unknown as ThreadTreeNode;
};
const project = (threads: ThreadTreeNode[]) => ({ project: { id: "p", title: "Shop", workspace_root: "/shop" }, threads }) as unknown as ProjectTreeNode;
const ids = (threads: ThreadTreeNode[]) => threads.map((tn) => tn.thread.id).join(" ");

describe("the threads under a leader", () => {
  test("are found at every depth, and a circle ends", () => {
    const under = underLeaders([project([thread("boss"), thread("a", "boss"), thread("ab", "a"), thread("x", "y"), thread("y", "x")])]);
    expect(ids(under.get("boss")!)).toBe("a ab");
    expect(ids(under.get("x")!)).toBe("y");
  });

  test("say in one line what matters most", () => {
    const asks = thread("a", "boss", { live_status: "input" });
    const works = thread("b", "boss", { live_status: "working" });
    const unread = thread("c", "boss", { live_status: "done" });
    expect(ledLine([asks, works, unread]).words).toBe("1 thread needs you");
    expect(ledLine([works, works, unread]).words).toBe("2 threads working");
    expect(ledLine([unread]).words).toBe("No threads working");
    expect(sorted([asks, works, unread]).done).toEqual([unread]);
    const waits = thread("d", "boss", { live_status: "update", goes_on: true });
    expect(ledLine([waits, unread]).words).toBe("1 thread working");
  });

  test("stand under it in the list, unless they are pinned or it isn't there", () => {
    const threads = [thread("boss"), thread("a", "boss"), thread("b", "boss", { pinned: 1 }), thread("c", "elsewhere")];
    expect(ids([...underTheirLeader({ threads }, threads)])).toBe("a");
    expect(ids([...underTheirLeader({ threads }, threads.slice(1))])).toBe("");
  });

  test("ask the person where their leader is", () => {
    const asks = { request_id: "r", question: "Which colour?", options: ["Red", "Blue"] };
    const [first, second, ...more] = askedByLed([
      thread("a", "boss", { live_status: "input", asks }),
      thread("bb", "boss", { live_status: "input", asks: { id: "m", reply: "All done.\n\nShould I publish it?" } }),
      thread("c", "boss", { live_status: "error" }),
    ]);
    expect(more).toEqual([]);
    expect([first.key, first.requestId, first.questions[0].options]).toEqual(["turn:r", "r", ["Red", "Blue"]]);
    expect([second.key, second.requestId, second.thread.title]).toEqual(["reply:m", undefined, "bb"]);
  });
});

describe("the conversation of a master", () => {
  const item = (role: string, content: string, meta: object = {}) => ({ id: content, role, content, metadata_json: JSON.stringify(meta) }) as unknown as TimelineItem;
  const seen = (...items: TimelineItem[]) => betweenUs(items).map((one) => one.content);
  const news = item("user", "[From [@Cart](nb-thread://c)]: I'm done.");

  test("has the person's messages and the answers to them", () => {
    expect(seen(item("user", "Build it"), item("reasoning", "Hm"), item("assistant", "On it"), news, item("assistant", "`[quiet]`"), item("user", "And?"), item("assistant", "Done"))).toEqual(["Build it", "On it", "And?", "Done"]);
  });

  test("keeps the answer when news came in the middle of it", () => {
    expect(seen(item("user", "Build it"), item("assistant", "Let me see", { goes_on: true }), news, item("assistant", "It stands"))).toEqual(["Build it", "It stands"]);
  });

  test("shows what it says about its threads, unless that is nothing", () => {
    expect(seen(news, item("assistant", "Part", { goes_on: true }), item("user", "How far?"), item("assistant", "Half"))).toEqual(["How far?", "Half"]);
    expect(seen(news, item("assistant", "The cart is ready", { kind: "told" }), item("assistant", "[quiet]"))).toEqual(["The cart is ready"]);
    expect(seen(news, item("assistant", "⚠ No room", { failure: { cause: "limit" } }))).toEqual(["⚠ No room"]);
    expect(seen(news, item("assistant", "All of it stands, 27 tests pass"))).toEqual(["All of it stands, 27 tests pass"]);
  });

  test("says nothing about a restart in work that isn't for the person", () => {
    const cut = item("assistant", "Half", { failure: { cause: "app_closed" } });
    const went = [item("epoch_divider", "Updated", { kind: "update_checkpoint" }), item("user", "Go on", { kind: "update_resume" })];
    expect(seen(news, cut, ...went, item("assistant", "[quiet]"))).toEqual([]);
    expect(seen(item("user", "Build it"), cut, ...went, item("assistant", "Built"))).toEqual(["Build it", "Half", "Updated", "Go on", "Built"]);
  });
});

const lane = (id: string, status = "running") => ({ id, status }) as SubagentLane;
const outline = (all: ThreadBranch[]): string => all.map(({ tn, children }) => tn.thread.id + (children.length ? `(${outline(children)})` : "")).join(" ");

describe("the tree of a master", () => {
  const team = [thread("a", "boss"), thread("sub", "boss"), thread("s1", "sub", { live_status: "working" }), thread("s2", "sub")];

  test("has threads under the threads that opened them", () => {
    expect(outline(branches("boss", team))).toBe("a sub(s1 s2)");
    expect(ids(within(branches("boss", team)[1]))).toBe("sub s1 s2");
  });

  test("is empty for one that leads nobody, and for one that isn't known", () => {
    expect(branches("boss", [])).toEqual([]);
    expect(branches("nobody", team)).toEqual([]);
    expect(counts([])).toEqual({ working: 0, needs: 0, agents: 0 });
  });

  test("ends where threads lead each other in a circle", () => {
    expect(outline(branches("boss", [thread("x", "boss"), thread("y", "x"), thread("boss", "y")]))).toBe("x(y)");
  });

  test("counts threads, questions and live agents at every depth", () => {
    const led = [thread("a", "boss", { live_status: "input" }), thread("s", "a", { lanes: [lane("1"), lane("2", "completed"), lane("3", "queued")] })];
    expect(counts(led)).toEqual({ working: 1, needs: 1, agents: 2 });
  });

  test("keeps a finished thread in sight while one under it works", () => {
    const { live, done } = byWork(branches("boss", team));
    expect([outline(live), outline(done)]).toEqual(["sub(s1 s2)", "a"]);
  });

  test("keeps in sight what goes on by itself, and counts it the same everywhere", () => {
    const led = [
      thread("again", "boss", { live_status: "waiting" }),
      thread("leads", "boss", { live_status: "update", goes_on: true }),
      thread("shell", "boss", { live_status: "done", left_running: ["npm test"] }),
      thread("helped", "boss", { lanes: [lane("1")] }),
      thread("over", "boss", { live_status: "done" }),
    ];
    const { live, done } = byWork(branches("boss", led));
    expect([outline(live), outline(done)]).toEqual(["again leads shell helped", "over"]);
    expect([counts(led).working, sorted(led).working.length, ledLine(led).words]).toEqual([4, 4, "4 threads working"]);
    // One that asks something is only among those.
    const asks = [thread("a", "boss", { live_status: "input", goes_on: true })];
    expect([counts(asks), sorted(asks).working]).toEqual([{ working: 0, needs: 1, agents: 0 }, []]);
  });

  test("belongs to a project's Master and to threads in Master mode", () => {
    expect([leads({ kind: "master", mode: "build" }), leads({ kind: "task", mode: "lead" }), leads({ kind: "task", mode: "build" })]).toEqual([true, true, false]);
  });

  test("leaves the project's Master at the top of the list, whoever leads it", () => {
    const master = thread("m", "boss");
    master.thread.kind = "master";
    const threads = [thread("boss"), master];
    expect(ids([...underTheirLeader({ threads }, threads)])).toBe("");
  });
});

describe("what stands under a thread in the list", () => {
  const own = [thread("a", "boss"), thread("b", "boss")];
  const lanes = [lane("1"), lane("2")];

  test("is hidden when it is folded, its own agents too", () => {
    expect(underRow(own, lanes, false, null, null)).toEqual({ unfolded: false, threads: [], lanes: [] });
    // Nobody chose yet: a leader starts folded.
    expect(underRow(own, lanes, null, null, null)).toEqual({ unfolded: false, threads: [], lanes: [] });
    expect(underRow(own, lanes, true, null, null)).toEqual({ unfolded: true, threads: own, lanes });
  });

  test("keeps what is open in sight", () => {
    expect(underRow(own, lanes, false, "b", "2")).toEqual({ unfolded: false, threads: [own[1]], lanes: [lanes[1]] });
  });

  test("shows the agents of a thread that leads nobody until they are folded", () => {
    expect(underRow([], lanes, null, null, null).lanes).toEqual(lanes);
    expect(underRow([], lanes, false, null, null).lanes).toEqual([]);
  });
});

describe("what needs the person", () => {
  const approval = (id: string, more: Partial<ApprovalRequest>) => ({ id, status: "pending", reason: "Wants to run `rm`", ...more }) as ApprovalRequest;

  test("is in one list: questions, approvals and failures", () => {
    const led = [
      thread("a", "boss", { live_status: "input", asks: { request_id: "r", question: "Which?", options: ["Red"] } }),
      thread("bb", "boss", { live_status: "approval" }),
      thread("ccc", "boss", { live_status: "error" }),
      thread("dddd", "boss", { live_status: "working", lanes: [lane("L")] }),
      thread("eeeee", "boss", { live_status: "working" }),
    ];
    const needs = needsOf(led, [
      approval("own", { thread_id: "bb" }),
      approval("agents", { thread_id: "bb", lane_id: "L" }),
      approval("elsewhere", { thread_id: "zz" }),
      approval("old", { thread_id: "bb", status: "approved" }),
    ]);
    expect(needs.map((need) => [need.tn.thread.id, need.approvals.map((one) => one.id).join(), need.question?.requestId, need.failed])).toEqual([
      ["a", "", "r", false],
      ["bb", "own", undefined, false],
      ["ccc", "", undefined, true],
      ["dddd", "agents", undefined, false],
    ]);
    expect(needsOf([], [approval("x", { thread_id: "a" })])).toEqual([]);
  });

  test("doesn't move what the person is about to press", () => {
    const waits = thread("waits", "boss", { live_status: "approval" });
    const failed = (id: string) => thread(id, "boss", { live_status: "error" });
    const order = (led: ThreadTreeNode[], asked: ApprovalRequest[], before: string[]) => inPlace(needsOf(led, asked), before).map((need) => need.tn.thread.id);
    const asks = [approval("own", { thread_id: "waits" })];
    // Its request isn't there yet, so its row will still grow.
    expect(order([waits, failed("broken")], [], [])).toEqual(["broken", "waits"]);
    expect(order([waits, failed("broken")], asks, ["broken"])).toEqual(["broken", "waits"]);
    expect(order([failed("new"), waits, failed("broken")], asks, ["broken", "waits"])).toEqual(["broken", "waits", "new"]);
    expect(order([waits, failed("broken")], asks, [])).toEqual(["waits", "broken"]);
  });

  test("comes one after the other and starts over", () => {
    expect([nextNeed(["a", "b"], null), nextNeed(["a", "b"], "a"), nextNeed(["a", "b"], "b"), nextNeed(["a", "b"], "gone"), nextNeed([], "a")]).toEqual(["a", "b", "a", "a", null]);
  });
});

describe("a message to many threads", () => {
  const all = branches("boss", [thread("a", "boss"), thread("s", "a"), thread("over", "boss", { status: "completed" })]);

  test("goes to the active ones that the leader opened", () => expect(broadcastTargets(all, null)).toEqual(["a"]));
  test("or to the picked ones, wherever they stand", () => expect(broadcastTargets(all, new Set(["s", "over"]))).toEqual(["s", "over"]));
  test("and never to one that isn't under it", () => {
    expect(broadcastTargets(all, new Set(["unknown"]))).toEqual([]);
    expect(broadcastTargets(all, new Set())).toEqual([]);
    expect(broadcastTargets([], null)).toEqual([]);
  });
});

describe("how much of its work a master's chat shows", () => {
  const item = (role: string, content: string) => ({ id: content, role, content, metadata_json: "{}" }) as unknown as TimelineItem;
  const done = item("user", "[From [@Cart](nb-thread://c)]: I'm done.\n\nAll 12 tests pass.");
  const chat = [item("user", "Build it"), item("reasoning", "Hm"), item("assistant", "On it"), done, item("assistant", "[quiet]")];

  test("is nothing, a line for each piece of news, or all", () => {
    expect(feedItems(chat, "quiet").map((one) => one.content)).toEqual(["Build it", "On it"]);
    expect(feedItems(chat, "compact").map((one) => one.content)).toEqual(["Build it", "On it", done.content]);
    expect(feedItems(chat, "full")).toBe(chat);
  });

  test("puts news in few words", () => {
    const news = [
      "[From [@Cart](nb-thread://c)]: I'm done.\n\nIt works.",
      "[From [@Shop [2]](nb-thread://s)]: I could not go on: no room\n\n",
      "[From [@Mail](nb-thread://m)]: **Which** sender do we use?\nMore.",
    ].join("\n\n");
    expect(flowLines(news).map((line) => [line.threadId, line.title, line.what, line.failed])).toEqual([
      ["c", "Cart", "done", false],
      ["s", "Shop [2]", "failed", true],
      ["m", "Mail", "Which sender do we use?", false],
    ]);
  });

  test("never folds the person's own words into a line", () => {
    expect(flowLines("I'm done.")).toEqual([]);
    expect(isNews(item("user", "I'm done."))).toBe(false);
    expect(isNews(item("user", `Wait.\n\n${done.content}`))).toBe(false);
    expect(isNews(item("assistant", done.content))).toBe(false);
  });
});

describe("kept browser preferences", () => {
  test("invalidates cached localStorage maps when another window fires a storage event", () => {
    const backing = new Map<string, string>([
      ["nb-code-feed", JSON.stringify({ t1: "quiet" })],
      ["nb-code-unfolded-list", JSON.stringify({ t1: false })],
    ]);
    const target = new EventTarget();
    const prevWindow = (globalThis as { window?: unknown }).window;
    const prevStorage = (globalThis as { localStorage?: unknown }).localStorage;
    (globalThis as { window?: unknown }).window = target;
    (globalThis as { localStorage?: unknown }).localStorage = {
      getItem: (k: string) => backing.get(k) ?? null,
      setItem: (k: string, v: string) => void backing.set(k, v),
    };
    try {
      expect(kept<string>("nb-code-feed").t1).toBe("quiet");
      expect(kept<boolean>("nb-code-unfolded-list").t1).toBe(false);

      // Another window writes a new value and triggers a keyed storage event.
      backing.set("nb-code-feed", JSON.stringify({ t1: "full" }));
      const keyed = Object.assign(new Event("storage"), { key: "nb-code-feed" });
      target.dispatchEvent(keyed);
      expect(kept<string>("nb-code-feed").t1).toBe("full");
      expect(kept<boolean>("nb-code-unfolded-list").t1).toBe(false);

      // Another window clears storage (key === null).
      backing.clear();
      const cleared = Object.assign(new Event("storage"), { key: null });
      target.dispatchEvent(cleared);
      expect(kept<string>("nb-code-feed")).toEqual({});
      expect(kept<boolean>("nb-code-unfolded-list")).toEqual({});
    } finally {
      if (prevWindow === undefined) delete (globalThis as { window?: unknown }).window;
      else (globalThis as { window?: unknown }).window = prevWindow;
      if (prevStorage === undefined) delete (globalThis as { localStorage?: unknown }).localStorage;
      else (globalThis as { localStorage?: unknown }).localStorage = prevStorage;
    }
  });
});

describe("what the plans have left", () => {
  const plan = (provider_id: string, status: ProviderHeadroom["status"], remaining_pct: number | null) => ({ provider_id, name: provider_id, status, remaining_pct, windows: [] });

  test("puts the one with the most first and a used up one last", () => {
    const sortedPlans = byHeadroom([plan("out", "exhausted", 0), plan("who", "unknown", null), plan("some", "available", 40), plan("low", "low", 9), plan("most", "available", 90)]);
    expect(sortedPlans.map((one) => one.provider_id)).toEqual(["most", "some", "low", "who", "out"]);
  });

  test("goes by the tightest limit of the usage page", () => {
    const limit = (label: string, left_percent: number) => ({ id: label, label, left_percent, resets_at: `${label}-reset`, runs_out_at: null, pace: null });
    const of = (id: string, ...windows: ReturnType<typeof limit>[]): Plan => ({
      id, name: null, kind: "plan", status: "ok", observed_at: null, error: null, windows, subscriptions: [], with_some_left: null, balance: null, hours: null, local: null,
    });
    const others: Plan[] = [{ ...of("money"), kind: "balance" }, { ...of("machines"), kind: "hours" }, { ...of("here"), kind: "local" }, { ...of("nobody"), status: "signed_out" }];
    const read = headroomFromPlans([of("a", limit("Weekly", 80), limit("5-hour", 0)), of("b", limit("Weekly", 10)), of("c", limit("Weekly", 50)), of("d"), ...others]);
    expect(read.map((one) => [one.provider_id, one.status, one.remaining_pct, one.reset_at])).toEqual([
      ["a", "exhausted", 0, "5-hour-reset"],
      ["b", "low", 10, "Weekly-reset"],
      ["c", "available", 50, "Weekly-reset"],
      ["d", "unknown", null, undefined],
    ]);
  });
});
