import { useEffect, useMemo, useRef, useState } from "react";
import type { LinkPanel } from "../deepLinks";
import { toDraft } from "../composer/message";
import { addToDraft } from "../composer/useDraft";
import type { SidePanelView } from "../components/SidePanelHeader";
import { useDrawer } from "../hooks/useDrawer";
import { type PanelTab, VIEW_BY_SUBTAB, SUBTAB_BY_VIEW, PANE } from "./shell";
import type { useSelection } from "./useSelection";
import type { useLayout } from "./useLayout";

/** The drawers, the tabs of the side panel and the message box they write into. */
export function useSidePanel({
  selectedThreadIdRef, selectedProjectIdRef, selectedProjectId, panelBeside, setPanelOpen, panelOpen, panelTab, sidebarBeside,
  sidebarOpen, pageWidth, sidebarWidth, alone, splitPanes, setWsSubTab, setPanelTab, setSidebarOpen, wsSubTab, refreshTeamState,
}: Pick<ReturnType<typeof useSelection>, "selectedThreadIdRef" | "selectedProjectIdRef" | "selectedProjectId"> &
  Pick<
    ReturnType<typeof useLayout>,
    "panelBeside" | "setPanelOpen" | "panelOpen" | "panelTab" | "sidebarBeside" | "sidebarOpen" | "pageWidth"
    | "sidebarWidth" | "alone" | "splitPanes" | "setWsSubTab" | "setPanelTab" | "setSidebarOpen" | "wsSubTab"
  > &
  {
  refreshTeamState: (pid?: string | null) => Promise<void>;
}) {
  const [terminalMounted, setTerminalMounted] = useState(false);
  /** Add text to a thread's message box, after whatever is already typed there. */
  const insertIntoComposer = (text: string, draftKey = composerKey()) => {
    if (draftKey) addToDraft(draftKey, toDraft(text));
    // On a small screen the message box is behind the panel the text came from.
    if (!panelBeside) setPanelOpen(false);
  };
  const composerKey = () =>
    selectedThreadIdRef.current ??
    (selectedProjectIdRef.current ? `proj:${selectedProjectIdRef.current}` : undefined);

  useEffect(() => {
    if (panelOpen && panelTab === "terminal") {
      setTerminalMounted(true);
    }
  }, [panelOpen, panelTab]);

  // The sidebar is a column on wide screens and a drawer (navOpen) on small ones.
  const [navOpen, setNavOpen] = useState(false);
  const navIsDrawer = !PANE && !sidebarBeside;
  const sidebarInline = !PANE && !navIsDrawer && sidebarOpen;
  /** No room in the header for the thread's title and words about its state. */
  const tightHeader = pageWidth - (sidebarInline ? sidebarWidth : 0) < 720;
  const panelShown = !PANE && panelOpen;
  const agentsShown = panelShown && panelTab === "agents";
  const navDrawerRef = useDrawer<HTMLDivElement>(navIsDrawer && navOpen, () => setNavOpen(false));
  const panelDrawerRef = useDrawer<HTMLElement>(panelShown && !panelBeside, () => setPanelOpen(false));

  // There is only room for one thread on a small screen.
  const splitShown = useMemo(() => (PANE || alone ? [] : splitPanes), [alone, splitPanes]);
  const splitShownRef = useRef<string[]>(splitShown);
  splitShownRef.current = splitShown;

  const openPanel = (panel: LinkPanel) => {
    if (panel === "diff" || panel === "files") {
      setWsSubTab(panel);
      setPanelTab("workspace");
    } else {
      setPanelTab(panel);
    }
    setPanelOpen(true);
  };

  const toggleSidebar = () => {
    if (navIsDrawer) setNavOpen((v) => !v);
    else setSidebarOpen((v) => !v);
  };

  const toggleSidePanelTab = (tab: PanelTab) => {
    window.dispatchEvent(new CustomEvent("nb-close-popovers"));
    if (panelOpen && panelTab === tab) {
      setPanelOpen(false);
    } else {
      setPanelTab(tab);
      setPanelOpen(true);
    }
  };

  const panelView: SidePanelView =
    panelTab === "browser"
      ? "live"
      : panelTab === "terminal" || panelTab === "agents"
        ? panelTab
        : VIEW_BY_SUBTAB[wsSubTab];

  const showPanelView = (view: SidePanelView) => {
    if (view === "live") setPanelTab("browser");
    else if (view === "terminal" || view === "agents") setPanelTab(view);
    else {
      setPanelTab("workspace");
      setWsSubTab(SUBTAB_BY_VIEW[view]);
      if (view === "team" && selectedProjectId) void refreshTeamState(selectedProjectId);
    }
  };

  return {
    terminalMounted, insertIntoComposer, composerKey, setNavOpen, navOpen, navIsDrawer, sidebarInline, tightHeader, panelShown,
    agentsShown, navDrawerRef, panelDrawerRef, splitShown, splitShownRef, openPanel, toggleSidebar, toggleSidePanelTab, panelView,
    showPanelView,
  };
}
