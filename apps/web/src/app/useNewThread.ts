import { useRef } from "react";
import { api, errorText } from "../api";
import { moveDraft } from "../composer/useDraft";
import { speedForModel } from "../modelEfforts";
import { sanitizeModelId } from "../modelLabels";
import { isEmptyDraft } from "../composer/drafts";
import { USUAL } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";

/** Starting a thread, and the computer it works on. */
export function useNewThread({
  notify, selectedThreadIdRef, selectionEpochRef, nextThread, modelsByProvider, defaultThreadHost, setNextThread, threadStateRef,
  projectOnlyState, threadStateCacheRef, cacheThreadState, treeRef, editThread, setDefaultThreadHost, change, providerId, model,
  speed, hasRoute, effort, refreshAll, openThread,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef" | "selectionEpochRef"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "nextThread" | "modelsByProvider" | "defaultThreadHost" | "setNextThread" | "threadStateRef" | "projectOnlyState"
    | "threadStateCacheRef" | "cacheThreadState" | "treeRef" | "editThread" | "setDefaultThreadHost"
  > &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useRoute>, "providerId" | "model" | "speed" | "hasRoute" | "effort"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "openThread">) {
  /** What costs extra is chosen anew for each thread, and so is a mode. */
  const chosenForNextThread = () => {
    if (!selectedThreadIdRef.current) return nextThread;
    const speeds = modelsByProvider[providerId]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model))?.speeds;
    return { ...USUAL, speed: speedForModel(speed, [], speeds) };
  };

  const openFresh = (thread: Parameters<typeof openThread>[0]) => {
    openThread(thread);
    window.dispatchEvent(new CustomEvent("nb-thread-started", { detail: thread.project_id }));
    requestAnimationFrame(() => {
      if (selectedThreadIdRef.current !== thread.id) return;
      document.querySelector<HTMLTextAreaElement>(`[data-composer-thread="${CSS.escape(thread.id)}"] textarea`)?.focus({ preventScroll: true });
    });
  };
  const startThread = async (pid: string, targetHost?: string, title = "New thread") => {
    const host = targetHost || defaultThreadHost || "mac";
    const epoch = selectionEpochRef.current;
    const { thread } = await api.createThread(pid, {
      kind: "task",
      title,
      ...(hasRoute && { provider_id: providerId, model, effort }),
      target_host: host,
      ...chosenForNextThread(),
    });
    setNextThread(USUAL);
    // An empty thread looks the same in any thread of its project, so it can open at once.
    const like = [threadStateRef.current, projectOnlyState, ...threadStateCacheRef.current.values()].find(
      (st) => st?.project.id === pid,
    );
    if (like) {
      cacheThreadState({
        ...like,
        thread,
        timeline: [],
        has_more: false,
        lanes: [],
        approvals: [],
        queued_thoughts: [],
        checkpoints: [],
        active_run: null,
        usage: undefined,
      });
    }
    // What was typed on the project's start page is for a new thread. It goes along before the box changes over.
    moveDraft(`proj:${pid}`, thread.id);
    if (selectionEpochRef.current === epoch) openFresh(thread);
    void refreshAll();
    if (host !== "mac") notify(`New thread works on ${host}`);
    return thread;
  };

  const startingThreadRef = useRef(false);
  const handleNewThread = async (pid: string, targetHost?: string) => {
    if (startingThreadRef.current) return;
    // One that is still empty does: nobody needs five of them.
    const host = targetHost || defaultThreadHost || "mac";
    const chosen = chosenForNextThread();
    const empty = treeRef.current
      .find((node) => node.project.id === pid)
      ?.threads.find(({ thread: t }) =>
        t.kind === "task" && !t.snoozed_until && !t.led_by && t.title === "New thread" && t.created_at === t.updated_at && !t.named_by && !t.worktree_path && t.status === "active" &&
        (!hasRoute || (t.provider_id === providerId && t.model === model && t.effort === effort)) && t.mode === chosen.mode && t.speed === chosen.speed &&
        t.target_host === host && isEmptyDraft(t.id));
    if (empty) {
      moveDraft(`proj:${pid}`, empty.thread.id);
      openFresh(empty.thread);
      return;
    }
    startingThreadRef.current = true;
    try {
      await startThread(pid, targetHost);
    } catch (e) {
      notify(`Could not start a thread: ${errorText(e)}`, { tone: "danger" });
    } finally {
      startingThreadRef.current = false;
    }
  };

  const handleChangeThreadHost = async (tid: string, nextHost: string) => {
    try {
      await change(
        () => editThread(tid, { target_host: nextHost }),
        () => api.updateThread(tid, { target_host: nextHost }),
      );
      notify(`This thread now works on ${nextHost === "mac" ? "this computer" : nextHost}`);
    } catch (e) {
      notify(`Could not change the computer: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSetDefaultThreadHost = async (host: string) => {
    try {
      await api.setDefaultThreadHost(host);
      setDefaultThreadHost(host);
      await refreshAll();
      notify(`New threads start on ${host === "mac" ? "this computer" : host}`);
    } catch (e) {
      notify(`Could not change where new threads start: ${errorText(e)}`, { tone: "danger" });
    }
  };

  return { startThread, handleNewThread, handleChangeThreadHost, handleSetDefaultThreadHost };
}
