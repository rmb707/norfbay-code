import { errorText } from "../api";
import { CommandPalette } from "../components/CommandPalette";
import { threadUrl } from "../deepLinks";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useAttention } from "./useAttention";
import type { useThreadActions } from "./useThreadActions";
import type { useNavigation } from "./useNavigation";
import type { useNewThread } from "./useNewThread";
import type { useProjectActions } from "./useProjectActions";
import type { useThreadList } from "./useThreadList";
import type { useProjectWork } from "./useProjectWork";

/** The command palette and what its entries do here. */
export function AppCommandPalette({
  notify, copyText, setShowCmdK, setShowOrganizer, setShowShortcuts, setShowAutomations, setCompareRequest, setShowOnboarding,
  setShowWhatsNew, setWhatsNewIncoming, openSettingsTab, setGlobalSearch, setBrowserTask, setShowQuickOpen, setAddProject,
  setShowCrew, turnIntoProject, selectedProjectId, sys, tree, setPanelOpen, setPanelTab, setWsSubTab, alone, toggleSidebar,
  toggleSidePanelTab, activeThread, jumpToNextAttentionThread, handleExportThread, handleForkThread, handleSelectLane,
  openProject, openThread, splitWithLastThread, handleNewThread, handleToggleMaster, organizing, startRename, handleSettleThread,
  handleSyncDrive,
}: Pick<ReturnType<typeof useNotify>, "notify" | "copyText"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "setShowCmdK" | "setShowOrganizer" | "setShowShortcuts" | "setShowAutomations" | "setCompareRequest"
    | "setShowOnboarding" | "setShowWhatsNew" | "setWhatsNewIncoming" | "openSettingsTab" | "setGlobalSearch"
    | "setBrowserTask" | "setShowQuickOpen" | "setAddProject" | "setShowCrew" | "turnIntoProject"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys" | "tree"> &
  Pick<ReturnType<typeof useLayout>, "setPanelOpen" | "setPanelTab" | "setWsSubTab" | "alone"> &
  Pick<ReturnType<typeof useSidePanel>, "toggleSidebar" | "toggleSidePanelTab"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useAttention>, "jumpToNextAttentionThread"> &
  Pick<ReturnType<typeof useThreadActions>, "handleExportThread" | "handleForkThread"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane" | "openProject" | "openThread" | "splitWithLastThread"> &
  Pick<ReturnType<typeof useNewThread>, "handleNewThread"> &
  Pick<ReturnType<typeof useProjectActions>, "handleToggleMaster"> &
  Pick<ReturnType<typeof useThreadList>, "organizing" | "startRename" | "handleSettleThread"> &
  Pick<ReturnType<typeof useProjectWork>, "handleSyncDrive">) {
  return (
    <CommandPalette
      nodes={tree}
      projectId={selectedProjectId}
      thread={activeThread}
      onSelectProject={openProject}
      onSelectThread={openThread}
      onSelectLane={handleSelectLane}
      onSearchMessages={setGlobalSearch}
      onOpenFile={() => setShowQuickOpen(true)}
      onToggleBrowser={() => toggleSidePanelTab("browser")}
      onBrowserTask={(task) => {
        setBrowserTask(task);
        setPanelTab("browser");
        setPanelOpen(true);
      }}
      onToggleSidebar={toggleSidebar}
      onRenameThread={startRename}
      onSettleThread={(tid, settled) => void handleSettleThread(tid, settled)}
      onOrganize={(tid, wanted) => void organizing.organize([tid], wanted)}
      onSnoozeThread={(tid) => organizing.openSnooze([tid])}
      onMoveThread={(tid) => organizing.openMove([tid])}
      onCopyThreadLink={(tid) => void copyText(threadUrl(tid), "Link copied")}
      onNewThread={(pid) => void handleNewThread(pid)}
      onTurnIntoProject={turnIntoProject}
      onCreateProject={() => setAddProject("create")}
      onManageProfiles={() => openSettingsTab("profiles")}
      onEnableMaster={(pid) => void handleToggleMaster(pid, true)}
      onShowAgents={() => setShowCrew(true)}
      onTogglePty={() => toggleSidePanelTab("terminal")}
      onNotify={notify}
      onOpenDiff={() => {
        setPanelTab("workspace");
        setWsSubTab("diff");
        setPanelOpen(true);
      }}
      onSyncDrive={sys?.training.upload_enabled ? () => void handleSyncDrive().catch((e) => notify(errorText(e))) : undefined}
      onOpenImporter={() => openSettingsTab("import")}
      onOpenConnectors={() => openSettingsTab("connectors")}
      onOpenWalkthrough={() => setShowOnboarding(true)}
      onOpenUpdates={() => openSettingsTab("updates")}
      onOpenWhatsNew={() => {
        setWhatsNewIncoming(false);
        setShowWhatsNew(true);
      }}
      onOpenOrganizer={() => setShowOrganizer(true)}
      onOpenAutomations={() => setShowAutomations(true)}
      onOpenHealth={() => openSettingsTab("health")}
      onOpenShortcuts={() => setShowShortcuts(true)}
      onOpenSettings={openSettingsTab}
      onOpenUsage={() => openSettingsTab("usage")}
      onCompareModels={selectedProjectId ? () => setCompareRequest({ text: "", onSent: () => {} }) : undefined}
      onSplitThread={alone || !activeThread ? undefined : splitWithLastThread}
      onJumpNextAttention={jumpToNextAttentionThread}
      onForkThread={(t) => void handleForkThread(t)}
      onExportThread={(t) => void handleExportThread(t)}
      onClose={() => setShowCmdK(false)}
    />
  );
}
