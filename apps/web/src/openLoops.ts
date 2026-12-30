import { useEffect, useState } from "react";
import { jsonFetch } from "./api";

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

export const runningLoop = (row: LoopSummary) => row.running > 0 || (row.status === "running" && !row.queued);
export const needsOwner = (row: LoopSummary) =>
  row.status !== "stopped" && (row.queued > 0 || row.attention > 0 || row.status === "budget" || row.status === "blocked");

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
