import { useEffect, useRef } from "react";
import { api } from "../api";
import { MAX_SPLIT_PANES, landingThread, openInMainWindow, windowIsWatched } from "../deepLinks";
import { hasContent } from "../composer/message";
import { loadDraft } from "../composer/drafts";
import type { ProjectTreeNode, SubagentLane, Thread } from "../types";
import { PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useRefresh } from "./useRefresh";
import type { useEventStream } from "./useEventStream";
import type { useReadingPlace } from "./useReadingPlace";

/** Opening a project, thread or helper, and showing threads side by side. */
export function useNavigation({
  notify, setShowOrganizer, selectedProjectId, setSelectedLaneId, selectedThreadIdRef, selectedThreadId, treeRef, editThread,
  answers, editTreeThread, select, alone, splitPanes, setSplitPanes, openPanel, setNavOpen, activeThread, refreshAllSoon,
  threadIsOpen, visitedRef,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowOrganizer"> &
  Pick<
    ReturnType<typeof useSelection>,
    "selectedProjectId" | "setSelectedLaneId" | "selectedThreadIdRef" | "selectedThreadId"
  > &
  Pick<ReturnType<typeof useWorkspaceData>, "treeRef" | "editThread" | "answers" | "editTreeThread"> &
  Pick<ReturnType<typeof useFetching>, "select"> &
  Pick<ReturnType<typeof useLayout>, "alone" | "splitPanes" | "setSplitPanes"> &
  Pick<ReturnType<typeof useSidePanel>, "openPanel" | "setNavOpen"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAllSoon"> &
  Pick<ReturnType<typeof useEventStream>, "threadIsOpen"> &
  Pick<ReturnType<typeof useReadingPlace>, "visitedRef">) {
  // Selecting a subagent opens the interactive Subagent Control Side Panel without touching Master!
  const handleSelectLane = (lane: SubagentLane) => {
    // Open the chat that asked for it, which isn't always in the project the helper works on.
    const asker = lane.parent_thread_id;
    const home = asker
      ? treeRef.current.find((n) => n.threads.some((t) => t.thread.id === asker))?.project.id
      : lane.project_id;
    if (home && (home !== selectedProjectId || (asker && asker !== activeThread?.id))) {
      select(home, asker ?? null);
    }
    setSelectedLaneId(lane.id);
    openPanel("agents");
  };

  const landingIn = (nodes: ProjectTreeNode[], pid: string) =>
    landingThread(nodes.find((n) => n.project.id === pid)?.threads, hasContent(loadDraft(`proj:${pid}`)));

  /** Opens a project at its latest thread, or at its start page when it has none or something typed there waits. */
  const openProject = (pid: string) => {
    const latest = landingIn(treeRef.current, pid);
    if (latest) openThread(latest);
    else openStartPage(pid);
  };

  const openStartPage = (pid: string) => {
    setNavOpen(false);
    setSelectedLaneId(null);
    setShowOrganizer(false);
    select(pid, null);
  };

  // Clear the unread done/error highlight (approval and input requests stay until answered).
  const markThreadRead = (tid: string) => {
    void api.ackThread(tid).catch(() => {});
    const tn = treeRef.current.flatMap((n) => n.threads).find((it) => it.thread.id === tid);
    if (tn?.thread.woke_at) editThread(tid, { woke_at: null });
    const status = tn?.live_status;
    if (!status || !["done", "attention", "error", "update"].includes(status)) return;
    answers.outdate("workspace");
    editTreeThread(tid, { live_status: "idle", live_detail: null });
  };

  const openThread = (t: Thread) => {
    if (PANE) {
      openInMainWindow({ threadId: t.id });
      return;
    }
    setNavOpen(false);
    setSelectedLaneId(null);
    setShowOrganizer(false);
    markThreadRead(t.id);
    select(t.project_id, t.id);
  };

  const threadTitle = (tid: string) => {
    for (const node of treeRef.current) {
      const hit = node.threads.find((tn) => tn.thread.id === tid)?.thread;
      if (hit) return hit.kind === "master" ? `${node.project.title} master` : hit.title;
    }
    return "Thread";
  };

  const openInSplit = (tid: string) => {
    const main = selectedThreadIdRef.current;
    if (alone || !main) {
      openById(tid);
      return;
    }
    if (tid === main || splitPanes.includes(tid)) {
      notify("That thread is already open");
      return;
    }
    if (splitPanes.length >= MAX_SPLIT_PANES) {
      notify(`Split view holds ${MAX_SPLIT_PANES + 1} threads. Close one first.`);
      return;
    }
    setNavOpen(false);
    setSplitPanes([...splitPanes, tid]);
  };

  const closePane = (tid: string) => setSplitPanes((prev) => prev.filter((id) => id !== tid));

  /** Close the main pane: the next one takes its place. */
  const closeMainPane = () => {
    const [next, ...rest] = splitPanes;
    setSplitPanes(rest);
    if (next) openById(next);
  };

  const splitWithLastThread = () => {
    if (alone) return;
    const open = new Set([selectedThreadIdRef.current, ...splitPanes]);
    const byActivity = treeRef.current
      .flatMap((n) => n.threads.map((tn) => tn.thread))
      .filter((t) => t.status === "active")
      .sort((x, y) => y.updated_at.localeCompare(x.updated_at))
      .map((t) => t.id);
    const next = [...visitedRef.current, ...byActivity].find((tid) => !open.has(tid));
    if (next) openInSplit(next);
    else notify("No other thread to show");
  };

  // Choosing a thread that is already open in a pane swaps it with the main one.
  const mainThreadRef = useRef(selectedThreadId);
  useEffect(() => {
    const before = mainThreadRef.current;
    mainThreadRef.current = selectedThreadId;
    if (!selectedThreadId) return;
    setSplitPanes((prev) => {
      if (!prev.includes(selectedThreadId)) return prev;
      const swapped = before && !prev.includes(before);
      return swapped
        ? prev.map((id) => (id === selectedThreadId ? before : id))
        : prev.filter((id) => id !== selectedThreadId);
    });
  }, [selectedThreadId]);

  /** Open a thread that may not be in the sidebar (archived, or just created). */
  const openById = (id: string) => {
    const hit = treeRef.current
      .flatMap((n) => n.threads)
      .find((tn) => tn.thread.id === id || tn.thread.id === `t3_${id}`);
    if (hit) openThread(hit.thread);
    else select(null, id);
  };

  // A thread that finished while nobody was looking counts as read once its window has focus again.
  useEffect(() => {
    const onReturn = () => {
      if (!windowIsWatched()) return;
      for (const node of treeRef.current) {
        for (const tn of node.threads) {
          if ((tn.live_status === "done" || tn.live_status === "update") && threadIsOpen(tn.thread.id)) markThreadRead(tn.thread.id);
        }
      }
    };
    window.addEventListener("focus", onReturn);
    document.addEventListener("visibilitychange", onReturn);
    return () => {
      window.removeEventListener("focus", onReturn);
      document.removeEventListener("visibilitychange", onReturn);
    };
  }, []);

  // While the window was hidden the daemon counted changed lines less often. It hears first that the window is back.
  useEffect(() => {
    const onVisible = () => {
      if (!document.hidden) refreshAllSoon();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, []);

  return {
    handleSelectLane, landingIn, openProject, openStartPage, openThread, threadTitle, openInSplit, closePane, closeMainPane,
    splitWithLastThread, openById,
  };
}
