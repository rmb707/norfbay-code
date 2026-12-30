import { useEffect, useState } from "react";
import { errorText, jsonFetch } from "./api";

export type LoopTarget = { projectId: string; loopId?: string };
export const openLoops = (projectId: string, loopId?: string) => {
  window.dispatchEvent(new CustomEvent<LoopTarget>("nb-open-loops", { detail: { projectId, loopId } }));
};

export interface LoopSummary {
  project_id: string;
  id: string;
  goal: string;
  status: string;
  done: number;
  total: number;
  running: number;
  queued: number;
  attention: number;
  next_at: string | null;
}

export const runningLoop = (row: LoopSummary) => row.running > 0 || row.status === "running";
export const needsOwner = (row: LoopSummary) =>
  row.status !== "stopped" && ((row.attention > 0 && row.status !== "scheduled") || row.status === "budget" || row.status === "blocked");

export const refreshLoops = () => window.dispatchEvent(new Event("nb-loops-changed"));

/** A single compact read for every project, including projects with no chat threads. */
export function useLoopSummaries() {
  const [rows, setRows] = useState<LoopSummary[]>([]);
  useEffect(() => {
    let request: AbortController | undefined;
    let timer: number;
    async function read() {
      window.clearTimeout(timer);
      request?.abort();
      if (document.hidden) return;
      const next = request = new AbortController();
      let delay = 15000;
      try {
        const result = await jsonFetch<{ loops: LoopSummary[] }>("/api/loops/sidebar/summary", { signal: next.signal, cache: "no-store" });
        if (next.signal.aborted) return;
        if (result.loops.some(runningLoop)) delay = 3500;
        setRows((prior) => JSON.stringify(prior) === JSON.stringify(result.loops) ? prior : result.loops);
      } catch {
        // On reconnect keep the last known rows. Their board has the full refresh error.
      } finally {
        if (!next.signal.aborted) timer = window.setTimeout(read, delay);
      }
    }
    void read();
    window.addEventListener("nb-loops-changed", read);
    document.addEventListener("visibilitychange", read);
    return () => {
      request?.abort();
      window.clearTimeout(timer);
      window.removeEventListener("nb-loops-changed", read);
      document.removeEventListener("visibilitychange", read);
    };
  }, []);
  return rows;
}

export function loopOf(threadId: string | null) {
  return threadId?.startsWith("thr_loop_") ? threadId.slice(4) : undefined;
}

type Navigation = {
  selectedProjectId: string | null;
  selectedThreadId: string | null;
  openStartPage: (id: string) => void;
  select: (projectId: string | null, threadId: string | null) => void;
  setNavOpen: (open: boolean) => void;
  setSelectedLaneId: (id: string | null) => void;
  refreshAllSoon: () => void;
  notify: (message: string) => void;
};

/** A saved Loop uses the same selection, address and history as any other thread.
 * Only the unsaved editor has no thread ID. */
export function useLoopNavigation({ selectedProjectId, selectedThreadId, openStartPage, select, setNavOpen, setSelectedLaneId, refreshAllSoon, notify }: Navigation) {
  const [creating, setCreating] = useState<string | null>(null);
  const loopId = loopOf(selectedThreadId);
  // The Loops command opens the board. Selecting a thread opens the conversation.
  const [board, setBoard] = useState<string | undefined>();
  useEffect(() => {
    if (board && loopId !== board) setBoard(undefined);
  }, [loopId]);
  const open = (projectId: string, id?: string) => {
    setNavOpen(false);
    setSelectedLaneId(null);
    setCreating(id ? null : projectId);
    if (id) {
      setBoard(id);
      select(projectId, "thr_" + id);
      refreshAllSoon();
      window.dispatchEvent(new Event("nb-expand-loop"));
    } else openStartPage(projectId);
  };
  useEffect(() => {
    if (selectedThreadId || creating !== selectedProjectId) setCreating(null);
  }, [creating, selectedThreadId, selectedProjectId]);
  useEffect(() => {
    let stale = false;
    const choose = async (event: Event) => {
      const {projectId, loopId: target} = (event as CustomEvent<LoopTarget>).detail;
      if (target) return open(projectId, target);
      if (projectId === selectedProjectId && loopId) return open(projectId, loopId);
      try {
        const data = await jsonFetch<{loops: {id:string; status:string; sources?: {id:string}[]}[]}>(`/api/loops/${encodeURIComponent(projectId)}`, {cache:"no-store"});
        if (stale) return;
        const linked = data.loops.filter(row => row.sources?.some(s => s.id === selectedThreadId));
        const row = linked.find(r => !["stopped","completed"].includes(r.status)) ?? linked[0] ?? data.loops[0];
        open(projectId, row?.id);
      } catch (error) {
        if (!stale) notify(errorText(error));
      }
    };
    window.addEventListener("nb-open-loops", choose);
    return () => { stale = true; window.removeEventListener("nb-open-loops", choose); };
  }, [selectedProjectId, selectedThreadId]);
  if (!selectedProjectId || (!loopId && creating !== selectedProjectId)) return null;
  return {
    projectId: selectedProjectId, loopId, showBoard: board === loopId,
    open: (id: string) => open(selectedProjectId,id),
    close: () => { setCreating(null); openStartPage(selectedProjectId); },
  };
}
