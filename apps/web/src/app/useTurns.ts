import { useReducer, useRef } from "react";
import { turnFromSnapshot, type StreamingTurn } from "../liveTurn";
import type { StreamEvent } from "../types";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";

/** The running turn of every thread. */
export function useTurns({
  selectedThreadIdRef, threadStateRef, news, answers, editThreadState, refreshShown,
}: Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadStateRef" | "news" | "answers" | "editThreadState"> &
  {
  refreshShown: () => Promise<void>;
}) {
  // Async actions (draft state isolated inside memoized ComposerDock for 0ms keystroke latency)
  // The running turn of every thread. Only the one on screen is worth a redraw.
  const turnsRef = useRef<Record<string, StreamingTurn>>({});
  const liveTurnCountRef = useRef(0);
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const setTurn = (tid: string, turn: StreamingTurn | null) => {
    const prev = turnsRef.current[tid];
    const prevLive = Boolean(prev && !prev.over);
    const nextLive = Boolean(turn && !turn.over);
    const wasAnyLive = liveTurnCountRef.current > 0;
    if (prevLive !== nextLive) liveTurnCountRef.current += nextLive ? 1 : -1;
    if (turn) turnsRef.current[tid] = turn;
    else delete turnsRef.current[tid];
    const nowAnyLive = liveTurnCountRef.current > 0;
    if (tid === selectedThreadIdRef.current || wasAnyLive !== nowAnyLive) redraw();
  };
  /** The daemon tells every piece of this thread from now on. Those from before are only in what it has now. */
  const joinThread = (tid: string) => {
    pendingEventsRef.current.delete(tid);
    const turn = turnsRef.current[tid];
    if (tid !== selectedThreadIdRef.current) return setTurn(tid, null);
    if (turn && !turn.over) setTurn(tid, { ...turn, replaceSince: Date.now() });
    void refreshShown();
  };
  /** The model is done with this turn. `saved` says that the daemon has the reply in the thread. */
  const endTurn = (tid: string, saved: boolean) => {
    const run = threadStateRef.current?.active_run;
    const turn = turnsRef.current[tid] ?? (run?.thread_id === tid ? turnFromSnapshot(run) : null);
    if (!turn) return;
    if (saved && tid !== selectedThreadIdRef.current) setTurn(tid, null);
    else setTurn(tid, { ...turn, over: true, replaceSince: saved ? Date.now() : undefined });
  };

  /** A message that was taken back is not part of the conversation. */
  const dropMessage = (tid: string, id: string) => {
    news.message(tid, id, answers.ask(), null);
    editThreadState(tid, (st) => ({ ...st, timeline: st.timeline.filter((item) => item.id !== id) }));
    const turn = turnsRef.current[tid];
    if (turn) setTurn(tid, { ...turn, unread: turn.unread.filter((other) => other !== id) });
  };

  const pendingEventsRef = useRef(new Map<string, StreamEvent[]>());

  return { turnsRef, liveTurnCountRef, setTurn, joinThread, endTurn, dropMessage, pendingEventsRef };
}
