import { withMessage } from "./threadTimeline";
import type { ProjectTreeNode, SubagentLane, ThreadLiveStatus, ThreadTreeNode, TimelineItem } from "./types";

type Doing = Pick<ThreadTreeNode, "live_status" | "live_detail" | "live_from_helpers">;
/** Answers don't take long, so only the last messages can be missing from one. */
const MESSAGES_KEPT = 100;

type Lines = Pick<ThreadTreeNode, "lines_added" | "lines_deleted" | "changed_files">;

/** The list itself when `edit` changed nothing in it, so that nothing is drawn again. */
function edited<T>(list: T[], edit: (item: T) => T): T[] {
  const out = list.map(edit);
  return out.every((item, i) => item === list[i]) ? list : out;
}

function patched<T extends object>(item: T, patch: Partial<T> | undefined): T {
  return patch && Object.keys(patch).some((key) => (item[key as keyof T] || null) !== (patch[key as keyof T] || null)) ? { ...item, ...patch } : item;
}

/** What a thread that does nothing itself shows, as the daemon puts it in the list. */
function ofHelpers(lanes: SubagentLane[]): Doing {
  if (lanes.some((lane) => lane.status === "awaiting_approval")) {
    return { live_status: "approval", live_detail: "Approval required", live_from_helpers: true };
  }
  const lane = lanes.find((lane) => lane.status === "running" || lane.status === "queued");
  if (!lane) return { live_status: "idle", live_detail: null, live_from_helpers: false };
  return { live_status: "working", live_detail: lane.activity_detail ?? `${lane.agent_role} running`, live_from_helpers: true };
}

/**
 * What events said last of each thread, each helper at work and the changed lines in each folder. It goes on top of the
 * list and the open thread, so that those need not be loaded again. An answer that was asked for before an event may not
 * know of it, so whoever shows one passes when it was asked for (see `AnswerOrder`).
 */
export class LiveNews {
  private threads = new Map<string, { at: number; doing: Doing | null }>();
  private helpers = new Map<string, { at: number; doing: string }>();
  private folders = new Map<string, { at: number; lines: Lines }>();
  private messages = new Map<string, { at: number; thread: string; item: TimelineItem | null }>();

  /** Without a status, the thread does nothing itself. */
  thread(id: string, at: number, status: ThreadLiveStatus | null, detail: string | null) {
    this.threads.delete(id);
    this.threads.set(id, { at, doing: status && { live_status: status, live_detail: detail, live_from_helpers: false } });
    if (this.threads.size > 512) this.threads.delete(this.threads.keys().next().value!);
  }

  /** False when this is the first that is said of it since it began. */
  helper(id: string, at: number, doing: string): boolean {
    const known = this.helpers.has(id);
    this.helpers.delete(id);
    this.helpers.set(id, { at, doing });
    if (this.helpers.size > 1024) this.helpers.delete(this.helpers.keys().next().value!);
    return known;
  }

  /** It ended or began something else, which only the daemon knows in full. */
  forgetHelper(id: string) {
    this.helpers.delete(id);
  }

  folder(path: string, at: number, lines: Lines) {
    this.folders.delete(path);
    this.folders.set(path, { at, lines });
    if (this.folders.size > 256) this.folders.delete(this.folders.keys().next().value!);
  }

  /** A message that was saved, or taken back when there is no item. */
  message(thread: string, id: string, at: number, item: TimelineItem | null) {
    this.messages.delete(id);
    this.messages.set(id, { at, thread, item });
    if (this.messages.size > MESSAGES_KEPT) this.messages.delete(this.messages.keys().next().value!);
  }

  /** The messages of a thread with those saved after `asked`, and without those taken back since. */
  timeline(thread: string, shown: TimelineItem[], asked: number): TimelineItem[] {
    let out = shown;
    for (const [id, news] of this.messages) {
      if (news.thread !== thread || news.at <= asked) continue;
      if (news.item) out = withMessage(out, news.item);
      else if (out.some((item) => item.id === id)) out = out.filter((item) => item.id !== id);
    }
    return out;
  }

  /** `lanes` with what was said after `asked`. */
  lanes(lanes: SubagentLane[], asked: number): SubagentLane[] {
    return edited(lanes, (lane) => {
      const news = lane.status === "running" ? this.helpers.get(lane.id) : undefined;
      return news && news.at > asked ? patched(lane, { activity_detail: news.doing }) : lane;
    });
  }

  /** The same for everything that shows helpers. */
  state<T extends { lanes: SubagentLane[] }>(shown: T, asked: number): T {
    const lanes = this.lanes(shown.lanes, asked);
    return lanes === shown.lanes ? shown : { ...shown, lanes };
  }

  /** The same for the list of threads. */
  nodes(nodes: ProjectTreeNode[], asked: number): ProjectTreeNode[] {
    return edited(nodes, (node) => {
      // Nobody knows which of several threads in the same folder made its changes. The daemon counts them the same way.
      const inFolder = node.threads.filter((tn) => !tn.thread.worktree_path);
      const whose = inFolder.length === 1 ? inFolder[0] : inFolder.find((tn) => tn.thread.kind === "master");
      const threads = edited(node.threads, (tn) => {
        const news = this.threads.get(tn.thread.id);
        const lines = this.folders.get(tn.thread.worktree_path || (tn === whose ? node.project.workspace_root : ""));
        const next = this.state(tn, asked);
        const doing = news && news.at > asked ? (news.doing ?? ofHelpers(next.lanes)) : tn.live_from_helpers ? ofHelpers(next.lanes) : undefined;
        return patched(patched(next, doing), lines && lines.at > asked ? lines.lines : undefined);
      });
      if (threads === node.threads) return node;
      return { ...node, threads, active_threads: threads.filter((tn) => tn.live_status === "working" || tn.live_status === "approval").length };
    });
  }
}
