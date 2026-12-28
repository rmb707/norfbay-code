import { useRef } from "react";
import { api } from "../api";
import { openInMainWindow } from "../deepLinks";
import { mergeThreadState } from "../threadTimeline";
import { isTold } from "../led";
import { reuse } from "../utils/reuse";
import type { TimelineItem } from "../types";
import { LINK, PANE, NEWEST_PAGE } from "./shell";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTurns } from "./useTurns";

/** Loading a thread or project, and showing a change while it is saved. */
export function useFetching({
  selectedThreadIdRef, selectedProjectIdRef, setSelectedProjectId, selectionEpochRef, setSelectedThreadId, treeRef,
  threadStateRef, loadedProject, answers, setTree, setLoadedProject, showThreadState, news, threadStateCacheRef, setLoadedThread,
  turnsRef, setTurn, refreshNow,
}: Pick<
    ReturnType<typeof useSelection>,
    "selectedThreadIdRef" | "selectedProjectIdRef" | "setSelectedProjectId" | "selectionEpochRef"
    | "setSelectedThreadId"
  > &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "treeRef" | "threadStateRef" | "loadedProject" | "answers" | "setTree" | "setLoadedProject" | "showThreadState"
    | "news" | "threadStateCacheRef" | "setLoadedThread"
  > &
  Pick<ReturnType<typeof useTurns>, "turnsRef" | "setTurn"> &
  {
  refreshNow: () => Promise<void>;
}) {
  const prefetchTimerRef = useRef<number | null>(null);
  const inflightPrefetchRef = useRef<Set<string>>(new Set());

  /** Show a change at once, save it, and take it back if that fails. */
  const change = async <T,>(show: () => void, save: () => Promise<T>): Promise<T> => {
    const before = { tree: treeRef.current, thread: threadStateRef.current, project: loadedProject };
    const saved = answers.startChange();
    show();
    try {
      return await save();
    } catch (err) {
      setTree(before.tree);
      setLoadedProject(before.project);
      if (before.thread) showThreadState(before.thread);
      throw err;
    } finally {
      saved();
      void refreshNow();
    }
  };

  /** Load a thread. An answer that something newer has overtaken is dropped. */
  const fetchThread = async (tid: string, signal?: AbortSignal, limit = NEWEST_PAGE) => {
    const asked = answers.ask();
    const answer = await api.threadState(tid, limit, signal);
    const st = { ...news.state(answer, asked), timeline: news.timeline(tid, answer.timeline, asked) };
    const shown = threadStateRef.current?.thread.id === tid ? threadStateRef.current : null;
    // Just after a reply ends, an answer can have neither the run nor the saved reply.
    const turn = turnsRef.current[tid];
    // What an agent says in between is not its reply.
    const lastOf = (items?: TimelineItem[]) => items?.findLast((item) => !isTold(item));
    const last = lastOf(st.timeline);
    const hasReply = last?.role === "assistant" && last.id !== lastOf(shown?.timeline)?.id;
    if (shown && turn?.over && !turn.replaceSince && !hasReply) return;
    if (!answers.accept(tid, asked)) return;
    const before = shown ?? threadStateCacheRef.current.get(tid);
    showThreadState(reuse(before, mergeThreadState(before, st)));
    if (turn?.over || turn?.replaceSince) setTurn(tid, null);
    if (selectedThreadIdRef.current !== tid) return;
    selectedProjectIdRef.current = st.project.id;
    setSelectedProjectId(st.project.id);
  };

  const fetchProject = async (pid: string, signal?: AbortSignal) => {
    const asked = answers.ask();
    const st = await api.projectState(pid, signal);
    // Its messages are those of all its threads, one after the other. A conversation is only ever shown for one thread.
    if (answers.accept(pid, asked)) setLoadedProject((prev) => reuse(prev, { ...st, timeline: [], queued_thoughts: [] }));
  };

  const select = (projectId: string | null, threadId: string | null) => {
    if (PANE) {
      // A pane stays on its own thread. Others open in the main window.
      if (threadId && threadId !== LINK.threadId) openInMainWindow({ threadId });
      return;
    }
    selectionEpochRef.current++;
    selectedProjectIdRef.current = projectId;
    selectedThreadIdRef.current = threadId;
    setSelectedProjectId(projectId);
    setSelectedThreadId(threadId);
    const cached = (threadId && threadStateCacheRef.current.get(threadId)) || null;
    threadStateRef.current = cached;
    if (cached) setLoadedThread(cached);
  };

  const prefetchThread = (tid: string) => {
    if (!tid || tid === selectedThreadIdRef.current) return;
    if (threadStateCacheRef.current.has(tid) || inflightPrefetchRef.current.has(tid)) return;
    if (prefetchTimerRef.current !== null) window.clearTimeout(prefetchTimerRef.current);
    prefetchTimerRef.current = window.setTimeout(() => {
      prefetchTimerRef.current = null;
      if (threadStateCacheRef.current.has(tid) || inflightPrefetchRef.current.has(tid)) return;
      inflightPrefetchRef.current.add(tid);
      fetchThread(tid)
        .catch(() => {})
        .finally(() => inflightPrefetchRef.current.delete(tid));
    }, 65);
  };

  return { change, fetchThread, fetchProject, select, prefetchThread };
}
