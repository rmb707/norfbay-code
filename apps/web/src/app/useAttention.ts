import { useEffect, useMemo } from "react";
import { isMuted, useAlerts } from "../notices/alerts";
import type { Thread } from "../types";
import { PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";

/** How many threads wait for the person, in the title of the window and on the app icon. */
export function useAttention({ notify, selectedThreadIdRef, tree, treeRef, activeThread, openThread }: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "tree" | "treeRef"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  {
  openThread: (t: Thread) => void;
}) {
  // Keep browser/macOS window title synced with live Needs-Me attention count!
  const alerts = useAlerts();
  const attentionCountGlobal = useMemo(() => {
    let count = 0;
    for (const node of tree) {
      for (const tn of node.threads) {
        if (isMuted(alerts, tn.thread.id, node.project.id)) continue;
        if (
          tn.live_status === "approval" ||
          tn.live_status === "input" ||
          tn.live_status === "attention" ||
          tn.live_status === "error" ||
          tn.lanes.some((l) => l.status === "awaiting_approval")
        ) {
          count++;
        }
      }
    }
    return count;
  }, [tree, alerts]);

  useEffect(() => {
    const name = PANE ? (activeThread?.title ?? "NB Code") : "NB Code";
    document.title = attentionCountGlobal > 0 && !PANE ? `(${attentionCountGlobal}) ${name}` : name;
    // The number on the icon of an installed app. Not every browser has one, or may use it.
    if (!PANE) void navigator.setAppBadge?.(attentionCountGlobal).catch(() => {});
  }, [attentionCountGlobal, activeThread?.title]);

  const jumpToNextAttentionThread = () => {
    const rank = (k: string) =>
      k === "approval" ? 0 : k === "input" || k === "attention" ? 1 : k === "error" ? 2 : 3;
    const candidates: Array<{ thread: Thread; rank: number }> = [];
    for (const node of treeRef.current) {
      for (const tn of node.threads) {
        const hasApp = tn.lanes.some((l) => l.status === "awaiting_approval");
        if (tn.live_status === "approval" || hasApp) {
          candidates.push({ thread: tn.thread, rank: 0 });
        } else if (tn.live_status === "input" || tn.live_status === "attention") {
          candidates.push({ thread: tn.thread, rank: 1 });
        } else if (tn.live_status === "error") {
          candidates.push({ thread: tn.thread, rank: 2 });
        } else if (tn.live_status === "done") {
          candidates.push({ thread: tn.thread, rank: 3 });
        }
      }
    }
    candidates.sort((a, b) => a.rank - b.rank || rank(a.thread.status) - rank(b.thread.status));
    if (candidates.length === 0) {
      notify("All clear — no threads waiting on you");
      return;
    }
    const curIdx = candidates.findIndex((c) => c.thread.id === selectedThreadIdRef.current);
    openThread(candidates[(curIdx + 1) % candidates.length].thread);
  };

  return { jumpToNextAttentionThread };
}
