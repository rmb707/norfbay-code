import { useState } from "react";
import { api, errorText, jsonFetch } from "../api";
import { actOnGoal } from "../composer/goal";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";
import type { useRefresh } from "./useRefresh";

/** Summarizing a long thread, and its goal. */
export function useCompactAndGoal({
  notify, selectedThreadIdRef, editThreadState, sys, setSys, activeThread, refreshShown, refreshStatusNow,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editThreadState" | "sys" | "setSys"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown" | "refreshStatusNow">) {
  const [compactingThreads, setCompactingThreads] = useState<ReadonlySet<string>>(new Set());

  const handleCompactThread = async () => {
    const t = activeThread;
    if (!t || compactingThreads.has(t.id)) return;
    setCompactingThreads((prev) => new Set(prev).add(t.id));
    try {
      const res = await api.compactThread(t.id);
      if (res.queued || res.pending) {
        editThreadState(t.id, (st) => ({ ...st, compact_pending: true }));
        notify("Compacts when this reply ends");
      } else {
        if (selectedThreadIdRef.current === t.id) await refreshShown();
        const count = res.compacted_messages ?? 0;
        notify(`Summarised ${count} earlier message${count === 1 ? "" : "s"}`, { tone: "success" });
      }
    } catch (e) {
      notify(`Could not compact: ${errorText(e)}`, { tone: "danger", durationMs: 8000 });
    } finally {
      setCompactingThreads((prev) => new Set([...prev].filter((id) => id !== t.id)));
    }
  };

  const handleCancelCompactThread = async () => {
    const t = activeThread;
    if (!t) return;
    try {
      await api.cancelCompactThread(t.id);
      editThreadState(t.id, (st) => ({ ...st, compact_pending: false }));
    } catch (e) {
      notify(`Could not cancel: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleToggleAutoCompact = async (on: boolean) => {
    const prev = sys?.auto_compact ?? true;
    setSys((cur) => (cur ? { ...cur, auto_compact: on } : cur));
    try {
      const current = await jsonFetch<{ harness: Record<string, unknown> }>("/api/settings");
      await jsonFetch("/api/settings/harness", {
        method: "PUT",
        body: JSON.stringify({ ...current.harness, auto_compact: on }),
      });
      void refreshStatusNow();
    } catch (e) {
      setSys((cur) => (cur ? { ...cur, auto_compact: prev } : cur));
      notify(`Could not save setting: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleGoal = async (tid: string | null, what: "pause" | "resume" | "clear") => {
    if (!tid) return notify("There is no goal here yet. Set one with /goal and what should be true.");
    try {
      const goal = await actOnGoal(tid, what);
      editThreadState(tid, (st) => ({ ...st, goal }));
      if (what === "clear") notify("Goal cleared");
    } catch (e) {
      notify(`Could not ${what} the goal: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleGoalLimit = async (tid: string, limit: { max_turns?: number; max_minutes?: number }) => {
    try {
      const { goal } = await api.changeGoal(tid, limit);
      editThreadState(tid, (st) => ({ ...st, goal }));
    } catch (e) {
      notify(`Could not change the limit: ${errorText(e)}`, { tone: "danger" });
    }
  };

  return {
    compactingThreads, handleCompactThread, handleCancelCompactThread, handleToggleAutoCompact, handleGoal, handleGoalLimit,
  };
}
