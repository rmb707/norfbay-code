import { useMemo, useRef, useState } from "react";
import { api, errorText } from "../api";
import { hostWindow } from "../deepLinks";
import { isOnThisComputer } from "../daemonTransport";
import { environmentOf } from "../components/EnvironmentPicker";
import { pickedPullIn, type PickedPull } from "../pulls/pulls";
import { useThreadPulls } from "../pulls/useThreadPulls";
import type { Place } from "../files/fileApi";
import { largeNow, openLarge, type FileTarget, type LargeFile } from "../files/openFiles";
import { PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useSidePanel } from "./useSidePanel";

/** The thread or project on screen, its files and its pull requests. */
export function useShownThread({ notify, selectedProjectId, threadState, projectOnlyState, composerKey }: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadState" | "projectOnlyState"> &
  Pick<ReturnType<typeof useSidePanel>, "composerKey">) {
  const showFile = (target: FileTarget) => {
    const place = filePlaceRef.current;
    if (!place) return;
    const file: LargeFile = { place, target, draft: composerKey() ?? "", from: window };
    // A split pane is too small to read in, so the app around it shows the file.
    const host = hostWindow();
    if (host) host.dispatchEvent(new CustomEvent("nb-large-file", { detail: file }));
    else openLarge(file);
  };
  /** A link inside a large file is about the project and the message of that file. */
  const followLink = (target: FileTarget) => {
    const around = largeNow();
    if (around) openLarge({ ...around, target });
    else showFile(target);
  };

  const activeState = threadState ?? projectOnlyState;
  const activeThread = threadState?.thread ?? null;
  const activeEnvironment = useMemo(() => environmentOf(activeThread), [activeThread?.execution_env, activeThread?.runs_on, activeThread?.worktree_path]);
  const threadPulls = useThreadPulls(PANE ? null : (activeThread?.id ?? null));
  const [pickedPull, setPickedPull] = useState<PickedPull | null>(null);
  const shownPull = pickedPullIn(pickedPull, selectedProjectId, activeThread?.id ?? null);
  const filePlace: Place | null = activeState && {
    projectId: activeState.project.id,
    threadId: activeThread?.worktree_path ? activeThread.id : undefined,
    root: activeThread?.worktree_path || activeState.project.workspace_root,
  };
  const filePlaceRef = useRef(filePlace);
  filePlaceRef.current = filePlace;
  const activeStageKey = activeThread?.id ?? activeState?.project.id ?? null;

  // The same function for good, or every line of the changes would be drawn again.
  const [openLine] = useState(() => {
    if (!isOnThisComputer()) return null;
    return (path: string, line: number) => {
      const place = filePlaceRef.current;
      if (!place) return;
      api.openInEditor({ project_id: place.projectId, thread_id: place.threadId, path, from_repository: true, line })
        .then(({ opened_in }) => notify(`Opened in ${opened_in}`), (err) => notify(errorText(err), { tone: "danger" }));
    };
  });

  return {
    showFile, followLink, activeState, activeThread, activeEnvironment, threadPulls, setPickedPull, shownPull, filePlace,
    filePlaceRef, activeStageKey, openLine,
  };
}
