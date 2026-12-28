import { api } from "../api";
import { orLose } from "../components/LoseAnyway";
import type { Environment } from "../components/EnvironmentPicker";
import { PlaceBar, ThreadWorktreeBar } from "../components/ThreadWorktreeBar";
import type { Thread } from "../types";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";
import type { useWorktree } from "./useWorktree";
import type { useSideViews } from "./useSideViews";

/** The bar of a thread that works in its own copy or elsewhere. */
export function useWorktreeBar({
  notify, setWorktreeToDiscard, sys, activeThread, threadPulls, moveThread, workIn, worktreeStatusByThread,
  worktreeStatusLoading, refreshThreadWorktreeStatus, reloadThread, restoreWorktree, openDiffInspector,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setWorktreeToDiscard"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread" | "threadPulls"> &
  Pick<
    ReturnType<typeof useWorktree>,
    "moveThread" | "workIn" | "worktreeStatusByThread" | "worktreeStatusLoading" | "refreshThreadWorktreeStatus"
    | "reloadThread" | "restoreWorktree"
  > &
  Pick<ReturnType<typeof useSideViews>, "openDiffInspector">) {
  /** Its Merge is for one thread only, so in a split view it stands above that thread. */
  const placeOf = (thread: Thread) => ({
    thread,
    canRent: Boolean(sys?.boat_configured),
    onMove: (to: string) => moveThread(thread, to),
    onChooseEnvironment: (place: Environment) => workIn(thread, place),
    onError: (error: string) => notify(error, { tone: "danger" }),
  });
  const worktreeBar = activeThread?.runs_on && !activeThread.worktree_path ? (
    <PlaceBar key={activeThread.id} {...placeOf(activeThread)} />
  ) : activeThread?.worktree_path && activeThread.branch && (
    <ThreadWorktreeBar
      {...placeOf(activeThread)}
      key={`${activeThread.id}:${activeThread.branch}`}
      status={worktreeStatusByThread[activeThread.id] ?? null}
      loadingStatus={worktreeStatusLoading}
      pullRequestUrl={threadPulls.find((pull) => !["merged", "closed"].includes(pull.status))?.url}
      onRefresh={() => void refreshThreadWorktreeStatus(activeThread.id)}
      onOpenDiff={() => openDiffInspector()}
      onMerge={async (req) => {
        const res = await orLose((anyway) => api.mergeThreadWorktree(activeThread.id, { ...req, anyway }));
        await reloadThread(activeThread.id);
        if (res.ok) notify(res.summary, { tone: "success" });
        if (!res.cleaned_up) void refreshThreadWorktreeStatus(activeThread.id);
        return res;
      }}
      onRestore={() => restoreWorktree(activeThread)}
      onDiscard={() => {
        void refreshThreadWorktreeStatus(activeThread.id);
        setWorktreeToDiscard(activeThread);
      }}
    />
  );

  return { worktreeBar };
}
