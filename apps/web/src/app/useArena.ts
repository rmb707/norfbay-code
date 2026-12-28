import { useCallback, useEffect, useState } from "react";
import { api, errorText } from "../api";
import type { ArenaMatrix } from "../components/CompareArena";
import { formatModelLabel } from "../modelLabels";
import type { CompareResult, CompareTarget } from "../types";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useLayout } from "./useLayout";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";

/** One prompt for several models, and comparing what they made. */
export function useArena({
  notify, activeArenaIdRef, activeArenaId, compareRequest, setCompareRequest, selectedProjectId, selectedThreadId, setSplitPanes,
  alone, providerId, model, effort, refreshAll, openById,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "activeArenaIdRef" | "activeArenaId" | "compareRequest" | "setCompareRequest"> &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId" | "selectedThreadId"> &
  Pick<ReturnType<typeof useLayout>, "setSplitPanes" | "alone"> &
  Pick<ReturnType<typeof useRoute>, "providerId" | "model" | "effort"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "openById">) {
  const [arenaMatrix, setArenaMatrix] = useState<ArenaMatrix | null>(null);
  const [arenaLoading, setArenaLoading] = useState(false);

  /** `quiet` when nobody asked for it just now. */
  const loadArena = useCallback(async (id: string, quiet = false) => {
    if (!quiet) setArenaLoading(true);
    try {
      const data = await api.getArena(id);
      if (activeArenaIdRef.current === id) setArenaMatrix(data);
    } catch (e) {
      if (!quiet) notify(`Could not load the comparison: ${errorText(e)}`, { tone: "danger" });
    } finally {
      if (!quiet) setArenaLoading(false);
    }
  }, []);

  useEffect(() => {
    setArenaMatrix(null);
    if (activeArenaId) void loadArena(activeArenaId);
  }, [activeArenaId, loadArena]);

  const arenaAtWork = !!activeArenaId && !!arenaMatrix?.candidates.some((c) => c.live_status === "working" || c.check.status === "running");
  useEffect(() => {
    if (!arenaAtWork || !activeArenaId) return;
    const timer = window.setInterval(() => void loadArena(activeArenaId, true), 4000);
    return () => window.clearInterval(timer);
  }, [arenaAtWork, activeArenaId, loadArena]);

  /** Send one prompt to several models. Each works in its own copy of the thread. */
  const handleCompare = async (text: string, targets: CompareTarget[], verifyCmd?: string) => {
    if (!compareRequest || !selectedProjectId) return;
    const { onSent } = compareRequest;
    // On a project home there is no thread to copy yet: make an empty one and put it away after.
    const base =
      selectedThreadId ??
      (await api.createThread(selectedProjectId, { kind: "task", title: "Compare", provider_id: providerId, model, effort }))
        .thread.id;
    let results: CompareResult[];
    try {
      results = (await api.compareModels(base, text, targets, verifyCmd)).threads;
    } finally {
      if (!selectedThreadId) await api.updateThread(base, { status: "archived" }).catch(() => {});
    }
    const started = results.flatMap((r) => (r.thread_id && !r.error ? [r.thread_id] : []));
    const failed = results
      .filter((r) => r.error)
      .map((r) => `${formatModelLabel(r.model)}: ${r.error}`)
      .join("\n");
    if (!started.length) throw new Error(failed || "No model started.");
    setCompareRequest(null);
    onSent();
    await refreshAll();
    openById(started[0]);
    setSplitPanes(alone ? [] : started.slice(1));
    if (failed) notify(failed, { tone: "danger", durationMs: 9000 });
    else if (alone) notify(`${started.length} runs started. The others are in the sidebar.`);
  };

  return { arenaMatrix, arenaLoading, loadArena, handleCompare };
}
