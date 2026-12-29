import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import { orLose } from "../components/LoseAnyway";
import type { WorkspaceMode } from "../components/ComposerDock";
import { ON_BOAT } from "../components/BoatPlace";
import { chooseEnvironment, type Environment } from "../components/EnvironmentPicker";
import type { ThreadWorktreeStatus } from "../components/ThreadWorktreeBar";
import { stopVoiceReadback } from "../components/VoiceReadbackButton";
import type { Thread } from "../types";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useShownThread } from "./useShownThread";

/** A thread's own copy of the project, and where the thread works. */
export function useWorktree({
  notify, setWorktreeToDiscard, setRewindTarget, setEditTarget, setTryAgainTarget, selectedThreadIdRef, editThread, answers,
  threadStateCacheRef, change, activeThread, refreshAll, refreshNow,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setWorktreeToDiscard" | "setRewindTarget" | "setEditTarget" | "setTryAgainTarget"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editThread" | "answers" | "threadStateCacheRef"> &
  Pick<ReturnType<typeof useFetching>, "change"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  {
  refreshAll: () => Promise<void>;
  refreshNow: () => Promise<void>;
}) {
  // Isolated worktree status per thread + checkpoint rewind state
  const [worktreeStatusByThread, setWorktreeStatusByThread] = useState<Record<string, ThreadWorktreeStatus | null>>({});
  const [worktreeStatusLoading, setWorktreeStatusLoading] = useState(false);

  const refreshThreadWorktreeStatus = async (tid: string) => {
    setWorktreeStatusLoading(true);
    try {
      const res = await api.threadWorktreeStatus(tid);
      setWorktreeStatusByThread((prev) => {
        const next = { ...prev, [tid]: res.status ?? null };
        const keys = Object.keys(next);
        if (keys.length > 24) {
          for (const old of keys.slice(0, keys.length - 24)) delete next[old];
        }
        return next;
      });
    } catch {
      // ignore transient status errors
    } finally {
      setWorktreeStatusLoading(false);
    }
  };

  const handleToggleWorkspaceMode = async (mode: WorkspaceMode) => {
    const t = activeThread;
    if (!t || t.kind === "master") return;
    try {
      const place = mode === "boat" ? ON_BOAT : "";
      if (t.runs_on && !t.worktree_path) {
        // It has a place without a copy, since that was merged or discarded.
        await workIn(t, { kind: mode });
      } else if (mode !== "local" && t.worktree_path) {
        await moveThread(t, place);
      } else if (mode !== "local") {
        await api.enableThreadWorktree(t.id, { runs_on: place });
        await reloadThread(t.id);
        void refreshThreadWorktreeStatus(t.id);
        notify(place ? "This thread works on Boat, in its own copy of the project" : "This thread now works in its own copy of the project", { tone: "accent" });
      } else if (t.worktree_path) {
        void refreshThreadWorktreeStatus(t.id);
        setWorktreeToDiscard(t);
      }
    } catch (err) {
      notify(`The worktree could not be made: ${errorText(err)}`, { tone: "danger" });
    }
  };

  /** From its next reply on. */
  const moveThread = async (t: Thread, runs_on: string) => {
    try {
      await change(
        () => editThread(t.id, { runs_on }),
        () => api.updateThread(t.id, { runs_on }),
      );
      notify(runs_on ? "This thread works on Boat from your next message on" : "This thread works on this computer from your next message on", { tone: "accent" });
    } catch (err) {
      notify(errorText(err), { tone: "danger" });
    }
    await reloadThread(t.id);
  };

  /** The page that asked shows why it didn't work. */
  const workIn = async (t: Thread, place: Environment) => {
    await orLose((anyway, goesOn) => chooseEnvironment(t.id, place, anyway, goesOn));
    await reloadThread(t.id);
    void refreshThreadWorktreeStatus(t.id);
    const where = place.kind === "container" ? "in a container" : place.kind === "ssh" ? `on ${place.host}` : place.kind === "boat" ? "on Boat" : "on this computer";
    notify(`This thread works ${where} from your next message on`, { tone: "accent" });
  };

  /** The daemon changed this thread. They may be looking at another one by now. */
  const reloadThread = async (tid: string) => {
    answers.outdate(tid);
    if (tid !== selectedThreadIdRef.current) threadStateCacheRef.current.delete(tid);
    await refreshNow();
  };

  const restoreWorktree = async (t: Thread) => {
    try {
      await api.restoreThreadWorktree(t);
      await reloadThread(t.id);
      void refreshThreadWorktreeStatus(t.id);
      notify("The worktree is back", { tone: "success" });
    } catch (err) {
      notify(errorText(err), { tone: "danger" });
    }
  };

  /** Takes the threads that were not chosen out of the archive, each with its copy. */
  const bringBack = async (threads: Thread[]) => {
    for (const t of threads) {
      try {
        await api.updateThread(t.id, { status: "active" });
      } catch (err) {
        notify(errorText(err), { tone: "danger" });
        continue;
      }
      await restoreWorktree(t);
    }
    await refreshAll();
  };

  const discardWorktree = async (t: Thread) => {
    await orLose((anyway) => api.discardThreadWorktree(t.id, anyway));
    setWorktreeStatusByThread((prev) => ({ ...prev, [t.id]: null }));
    await reloadThread(t.id);
    notify(`Worktree discarded. The thread goes on in ${t.runs_on ? "a new one" : "the project folder"}.`, {
      actionLabel: "Undo",
      onAction: () => void restoreWorktree(t),
      durationMs: 20_000,
    });
  };

  useEffect(() => {
    setRewindTarget(null);
    setEditTarget(null);
    setTryAgainTarget(null);
    stopVoiceReadback();
    if (!activeThread?.id || !activeThread.worktree_path) return;
    void refreshThreadWorktreeStatus(activeThread.id);
    const onDone = (e: Event) => {
      const d = (e as CustomEvent<{ threadId?: string }>).detail;
      if (d?.threadId === activeThread.id) {
        void refreshThreadWorktreeStatus(activeThread.id);
      }
    };
    window.addEventListener("nb-turn-complete", onDone);
    return () => window.removeEventListener("nb-turn-complete", onDone);
  }, [activeThread?.id, activeThread?.worktree_path]);

  return {
    worktreeStatusByThread, worktreeStatusLoading, refreshThreadWorktreeStatus, handleToggleWorkspaceMode, moveThread, workIn,
    reloadThread, restoreWorktree, bringBack, discardWorktree,
  };
}
