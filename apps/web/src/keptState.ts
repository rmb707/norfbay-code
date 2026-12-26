import type { ProjectTreeNode, ThreadStatePayload } from "./types";

/** The list of threads from an earlier visit. Nobody knows yet what runs or waits now, so it says nothing about that. */
export function treeAsKept(nodes: ProjectTreeNode[]): ProjectTreeNode[] {
  return nodes.map((node) => ({
    ...node,
    running_lanes: 0,
    active_threads: 0,
    threads: node.threads.map((tn) => ({ ...tn, live_status: "idle", live_detail: null, left_running: [], goes_on: false, lanes: [] })),
  }));
}

/** A thread from an earlier visit: its messages, without what may have been answered, sent or finished since. */
export function threadAsKept(state: ThreadStatePayload): ThreadStatePayload {
  return { ...state, kept: true, active_run: null, background: [], approvals: [], queued_thoughts: [], lanes: [] };
}
