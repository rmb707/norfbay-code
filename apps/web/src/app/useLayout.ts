import { useState } from "react";
import { useColumns } from "../hooks/useColumns";
import { type PanelTab, type WorkspaceSubTab, LINK, PANE, CAN_SPLIT } from "./shell";
import type { useSelection } from "./useSelection";

/** The sidebar, the side panel and the panes beside the thread, and how wide they are. */
export function useLayout({ firstSelection }: Pick<ReturnType<typeof useSelection>, "firstSelection">) {
  // Layout panels — Unified Apple-HIG Right Workbench Side Panel
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [boardExpanded, setBoardExpanded] = useState(false);
  const [panelOpen, setPanelOpen] = useState(!PANE && (LINK.panel !== null || LINK.laneId !== null));
  const [panelTab, setPanelTab] = useState<PanelTab>(() =>
    LINK.laneId !== null
      ? "agents"
      : LINK.panel === null || LINK.panel === "diff" || LINK.panel === "files"
        ? "workspace"
        : LINK.panel,
  );
  const [wsSubTab, setWsSubTab] = useState<WorkspaceSubTab>(LINK.panel === "files" ? "files" : "diff");

  // Threads shown beside the main one.
  const [splitPanes, setSplitPanes] = useState<string[]>(firstSelection.split);

  const {
    compact, pageWidth, sidebarBeside, panelBeside, sidebarWidth, panelWidth, sidebarMax, panelMax, setSidebarWidth, setPanelWidth,
  } = useColumns({ sidebarOpen, panelOpen, split: CAN_SPLIT && splitPanes.length > 0 });
  const alone = compact || !CAN_SPLIT;

  const resetLayout = () => {
    setSidebarWidth();
    setPanelWidth();
  };

  return {
    sidebarOpen, setSidebarOpen, boardExpanded, setBoardExpanded, setPanelOpen, panelOpen, panelTab, setPanelTab, wsSubTab,
    setWsSubTab, splitPanes, setSplitPanes, panelBeside, sidebarBeside, pageWidth, sidebarWidth, sidebarMax, setSidebarWidth,
    compact, panelWidth, panelMax, setPanelWidth, alone, resetLayout,
  };
}
