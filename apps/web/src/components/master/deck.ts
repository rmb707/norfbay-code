import { createContext, useContext, useEffect, useState } from "react";
import { headroom, masterTree, pendingApprovals } from "../../masterApi";
import type { ModelRoute } from "../../modelChoices";
import type { ApprovalRequest, MasterTreeNode, MasterTreeResponse, ProviderHeadroom, SubagentLane, Thread, ThreadTreeNode } from "../../types";
import type { ModelCatalog } from "../ModelRouteSelect";

/** What the person can do with a thread from its leader's panel. */
export interface DeckActions {
  onOpen: (thread: Thread) => void;
  onStop: (threadIds: string[]) => void;
  /** False when the answer didn't arrive. */
  onAnswer: (threadId: string, to: { requestId?: string; replyId?: string }, answer: string) => Promise<boolean>;
  onDecide: (approvalId: string, approve: boolean) => Promise<void>;
  onRoute: (thread: Thread, route: ModelRoute) => void;
  /** Lets a thread stand on its own. */
  onRelease: (thread: Thread) => void;
  onSelectLane: (lane: SubagentLane) => void;
  onNotify: (message: string, opts?: { tone?: "danger" }) => void;
}

export interface Deck extends DeckActions {
  catalog: ModelCatalog;
  providers: ProviderHeadroom[];
  /** Tokens and time of a thread, where the daemon counts them. */
  extras: ReadonlyMap<string, MasterTreeNode>;
  /** The picked threads, while the person picks. */
  picked: ReadonlySet<string> | null;
  onPick: (threadId: string) => void;
  now: number;
}

export const DeckContext = createContext<Deck | null>(null);
export const useDeck = () => useContext(DeckContext)!;

const flatten = (node: MasterTreeNode): [string, MasterTreeNode][] => [[node.thread_id, node], ...node.children.flatMap(flatten)];
const NONE: ReadonlyMap<string, MasterTreeNode> = new Map();

/** What the list of threads doesn't have: requests for approval, costs and what each plan has left. */
export function useDeckData(leaderId: string, led: ThreadTreeNode[], open: boolean) {
  const changed = led.map((tn) => `${tn.thread.id} ${tn.live_status} ${tn.thread.updated_at} ${tn.lanes.map((lane) => lane.status)}`).join("|");
  const [approvals, setApprovals] = useState<ApprovalRequest[]>([]);
  const [tree, setTree] = useState<MasterTreeResponse | null>(null);
  const [providers, setProviders] = useState<ProviderHeadroom[]>([]);
  const [asked, setAsked] = useState(0);

  useEffect(() => {
    if (!led.length) return;
    const gone = new AbortController();
    // Many threads move at once.
    const soon = window.setTimeout(() => {
      pendingApprovals(gone.signal).then(setApprovals).catch(() => {});
      if (open) masterTree(leaderId, gone.signal).then(setTree).catch(() => {});
    }, 250);
    return () => {
      window.clearTimeout(soon);
      gone.abort();
    };
  }, [leaderId, changed, open, asked]);

  useEffect(() => {
    if (!open) return;
    const load = () => void headroom().then(setProviders).catch(() => {});
    load();
    const every = window.setInterval(load, 60_000);
    return () => window.clearInterval(every);
  }, [open]);

  return {
    approvals,
    totals: tree?.totals ?? null,
    extras: tree ? new Map(flatten(tree.root)) : NONE,
    providers,
    reload: () => setAsked((n) => n + 1),
  };
}
