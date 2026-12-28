import { useEffect, useState } from "react";
import { api } from "../api";
import { openInMainWindow } from "../deepLinks";
import type { ToOpen } from "../pulls/pulls";
import { reuse } from "../utils/reuse";
import type { TeamProjectState } from "../types";
import { LINK, PANE } from "./shell";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";

/** What opens in the side panel: the browser, changes, a pull request and the team. */
export function useSideViews({
  setBrowserInitialUrl, setJiraOf, setPullListOf, selectedProjectIdRef, selectedThreadIdRef, selectedProjectId, setPanelOpen,
  setPanelTab, setWsSubTab, openPanel, setPickedPull,
}: Pick<ReturnType<typeof useDialogs>, "setBrowserInitialUrl" | "setJiraOf" | "setPullListOf"> &
  Pick<ReturnType<typeof useSelection>, "selectedProjectIdRef" | "selectedThreadIdRef" | "selectedProjectId"> &
  Pick<ReturnType<typeof useLayout>, "setPanelOpen" | "setPanelTab" | "setWsSubTab"> &
  Pick<ReturnType<typeof useSidePanel>, "openPanel"> &
  Pick<ReturnType<typeof useShownThread>, "setPickedPull">) {
  const [teamState, setTeamState] = useState<TeamProjectState | null>(null);

  const openInBrowser = (url: string) => {
    setBrowserInitialUrl(url);
    openPanel("browser");
  };

  const openDiffInspector = () => {
    // A pane has no side panel of its own.
    if (PANE && LINK.threadId) return openInMainWindow({ threadId: LINK.threadId, panel: "diff" });
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("diff");
  };

  /** Without an address, the one of the open thread. */
  const showPullRequest = (url: string | null) => {
    setPickedPull(url ? { url, projectId: selectedProjectIdRef.current, threadId: selectedThreadIdRef.current } : null);
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("pull");
  };
  useEffect(() => {
    const onOpen = (e: Event) => {
      const { projectId = selectedProjectIdRef.current, url, tab = "pulls" } = (e as CustomEvent<ToOpen>).detail;
      if (url) return showPullRequest(url);
      setJiraOf(null);
      setPullListOf(projectId ? { projectId, tab } : null);
    };
    window.addEventListener("nb-open-pull-request", onOpen);
    return () => window.removeEventListener("nb-open-pull-request", onOpen);
  }, []);

  const openTeamInspector = () => {
    setPanelOpen(true);
    setPanelTab("workspace");
    setWsSubTab("team");
    if (selectedProjectId) {
      void api.projectTeamState(selectedProjectId).then(setTeamState).catch(() => {});
    }
  };

  const refreshTeamState = async (pid = selectedProjectId) => {
    if (!pid) {
      setTeamState(null);
      return;
    }
    try {
      const next = await api.projectTeamState(pid);
      setTeamState(next);
    } catch {
      // non-blocking
    }
  };

  useEffect(() => {
    if (!selectedProjectId) {
      setTeamState(null);
      return;
    }
    let alive = true;
    const load = () => {
      void api
        .projectTeamState(selectedProjectId)
        .then((next) => {
          if (alive) setTeamState((prev) => reuse(prev, next));
        })
        .catch(() => {});
    };
    load();
    const timer = window.setInterval(load, 12_000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [selectedProjectId]);

  return { teamState, openInBrowser, openDiffInspector, showPullRequest, openTeamInspector, refreshTeamState };
}
