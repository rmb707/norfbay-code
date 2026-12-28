import { useEffect, useRef } from "react";
import { buildDeepLink, parseDeepLink, type LinkPanel } from "../deepLinks";
import { keepAddress, openAddress } from "../backButton";
import { hasContent } from "../composer/message";
import { loadDraft } from "../composer/drafts";
import { historyEntry, saveSetting, PANE } from "./shell";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";

/** The address follows the view, so that it can be copied, reloaded and gone back to. */
export function useViewAddress({
  viewLoaded, selectedProjectId, selectedThreadId, sys, treeLoaded, panelOpen, panelTab, wsSubTab, splitPanes, setSplitPanes,
  openStartPage, openById,
}: Pick<ReturnType<typeof useSelection>, "viewLoaded" | "selectedProjectId" | "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys" | "treeLoaded"> &
  Pick<ReturnType<typeof useLayout>, "panelOpen" | "panelTab" | "wsSubTab" | "splitPanes" | "setSplitPanes"> &
  {
  openStartPage: (pid: string) => void;
  openById: (id: string) => void;
}) {
  // Tell a waiting screenshotter that the sidebar, the first view, its panel and its panes are all drawn.
  const workspaceLoaded = sys !== null && treeLoaded;
  useEffect(() => {
    if (!viewLoaded || !workspaceLoaded) return;
    const timer = window.setInterval(() => {
      if (document.querySelector("[data-nb-loading]")) return;
      window.clearInterval(timer);
      window.requestAnimationFrame(() => {
        document.documentElement.dataset.nbReady = "1";
      });
    }, 60);
    return () => window.clearInterval(timer);
  }, [viewLoaded, workspaceLoaded]);

  const lastEntryRef = useRef(historyEntry());
  // Remember the view, and keep the address pointing at it so it can be copied or reloaded.
  const linkPanel: LinkPanel | null = !panelOpen
    ? null
    : panelTab !== "workspace"
      ? panelTab
      : wsSubTab === "diff" || wsSubTab === "files"
        ? wsSubTab
        : null;
  useEffect(() => {
    if (PANE || (!selectedProjectId && !selectedThreadId)) return;
    saveSetting(
      "nb-code:last-selection",
      JSON.stringify({ projectId: selectedProjectId, threadId: selectedThreadId, split: splitPanes }),
    );
    const url = buildDeepLink({
      projectId: selectedProjectId,
      threadId: selectedThreadId,
      panel: linkPanel,
      split: splitPanes,
    });
    // Another thread or project is a new entry, so the browser's Back returns to this one.
    const shown = parseDeepLink(window.location.search);
    const shownView = shown.threadId ?? shown.projectId;
    // A link to a project only leads on to its latest thread, and Back must not return to it. With something typed there
    // it stays open, so that is a page to return to.
    const ledOn = !shown.threadId && shown.projectId === selectedProjectId && !hasContent(loadDraft(`proj:${selectedProjectId}`));
    if (shownView && !ledOn && shownView !== (selectedThreadId ?? selectedProjectId)) {
      lastEntryRef.current = historyEntry() + 1;
      openAddress({ nbEntry: lastEntryRef.current }, url);
    } else {
      keepAddress({ ...window.history.state, nbEntry: historyEntry() }, url);
    }
  }, [selectedProjectId, selectedThreadId, linkPanel, splitPanes]);

  useEffect(() => {
    if (PANE) return;
    const onPopState = () => {
      const { threadId, projectId, split } = parseDeepLink(window.location.search);
      setSplitPanes(split);
      if (threadId) openById(threadId);
      // Only a start page that was open is among these addresses.
      else if (projectId) openStartPage(projectId);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, []);

  return { workspaceLoaded, lastEntryRef };
}
