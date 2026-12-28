import { api, errorText } from "../api";
import { threadUrl } from "../deepLinks";
import type { ProjectRowHandlers } from "../components/SidebarProject";
import { Sidebar } from "../components/Sidebar";
import { useStableHandlers, type HandlerProps } from "../hooks/useStableHandlers";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useFetching } from "./useFetching";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useThreadActions } from "./useThreadActions";
import type { useZoomControls } from "./useZoomControls";
import type { useNavigation } from "./useNavigation";
import type { useNewThread } from "./useNewThread";
import type { useProjectActions } from "./useProjectActions";
import type { useThreadList } from "./useThreadList";
import type { useSend } from "./useSend";
import type { useThreadControl } from "./useThreadControl";

/** What the sidebar can ask for. */
export function useSidebarHandlers({
  notify, copyText, setGlobalSearch, setShowCmdK, setShowTelemetry, setAddProject, openSettingsTab, turnIntoProject,
  setShowOrganizer, setShowAutomations, setIconPickerProject, prefetchThread, alone, setNavOpen, toggleSidebar,
  handleExportThreads, handleForkThread, handleExportThread, adjustBrowserZoom, openProject, openThread, handleSelectLane,
  openInSplit, handleSetDefaultThreadHost, handleNewThread, handleMakeMaster, handleSelectProfile, handleQuickCreateProfile,
  handleMoveProjectProfile, handleToggleMaster, handleTogglePin, handleRenameProject, handleHideProject, handleDeleteProject,
  organizing, handleRestoreThread, handleDeleteThread, handleStopThread, handleLead,
}: Pick<ReturnType<typeof useNotify>, "notify" | "copyText"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "setGlobalSearch" | "setShowCmdK" | "setShowTelemetry" | "setAddProject" | "openSettingsTab" | "turnIntoProject"
    | "setShowOrganizer" | "setShowAutomations" | "setIconPickerProject"
  > &
  Pick<ReturnType<typeof useFetching>, "prefetchThread"> &
  Pick<ReturnType<typeof useLayout>, "alone"> &
  Pick<ReturnType<typeof useSidePanel>, "setNavOpen" | "toggleSidebar"> &
  Pick<ReturnType<typeof useThreadActions>, "handleExportThreads" | "handleForkThread" | "handleExportThread"> &
  Pick<ReturnType<typeof useZoomControls>, "adjustBrowserZoom"> &
  Pick<ReturnType<typeof useNavigation>, "openProject" | "openThread" | "handleSelectLane" | "openInSplit"> &
  Pick<ReturnType<typeof useNewThread>, "handleSetDefaultThreadHost" | "handleNewThread"> &
  Pick<
    ReturnType<typeof useProjectActions>,
    "handleMakeMaster" | "handleSelectProfile" | "handleQuickCreateProfile" | "handleMoveProjectProfile"
    | "handleToggleMaster" | "handleTogglePin" | "handleRenameProject" | "handleHideProject" | "handleDeleteProject"
  > &
  Pick<ReturnType<typeof useThreadList>, "organizing" | "handleRestoreThread" | "handleDeleteThread"> &
  Pick<ReturnType<typeof useSend>, "handleStopThread"> &
  Pick<ReturnType<typeof useThreadControl>, "handleLead">) {
  /** Leave the sidebar drawer behind when something from it opens. */
  const leaveNav = (run: () => void) => {
    setNavOpen(false);
    run();
  };

  /** For the rows. The sidebar hands on what it doesn't use itself. */
  const masterOn = useStableHandlers<Required<Pick<ProjectRowHandlers, "onMakeMaster">>>({
    onMakeMaster: (pid, thread) => leaveNav(() => void handleMakeMaster(pid, thread)),
  });
  const sidebarOn = useStableHandlers<HandlerProps<typeof Sidebar>>({
    onResetZoom: () => adjustBrowserZoom(null),
    onOpenFolder: (p) =>
        void api
          .openPath(p)
          .then(() => notify("Folder opened"))
          .catch((e) => notify(`Could not open the folder: ${errorText(e)}`, { tone: "danger" })),
    onCopyPath: (p) => void copyText(p, "Folder path copied"),
    onSearchMessages: (query) => leaveNav(() => setGlobalSearch(query)),
    onOpenCommandPalette: () => leaveNav(() => setShowCmdK(true)),
    onOpenTelemetry: () => leaveNav(() => setShowTelemetry((v) => !v)),
    onAddProject: () => leaveNav(() => setAddProject("create")),
    onSelectProfile: (pid) => void handleSelectProfile(pid),
    onCreateProfile: handleQuickCreateProfile,
    onMoveProjectProfile: (projId, profId) => void handleMoveProjectProfile(projId, profId),
    onManageProfiles: () => leaveNav(() => openSettingsTab("profiles")),
    onSetDefaultThreadHost: (host) => void handleSetDefaultThreadHost(host),
    onSelectProject: openProject,
    onSelectThread: openThread,
    onPrefetchThread: prefetchThread,
    onSelectLane: (lane) => leaveNav(() => handleSelectLane(lane)),
    onNewThread: (pid, host) => leaveNav(() => void handleNewThread(pid, host)),
    onToggleMaster: (pid, enable) => void handleToggleMaster(pid, enable),
    onTogglePin: (pid, pinned) => void handleTogglePin(pid, pinned),
    onRenameProject: (pid, title) => void handleRenameProject(pid, title),
    onHideProject: (project) => void handleHideProject(project),
    onDeleteProject: (project, fromDisk) => handleDeleteProject(project, fromDisk),
    onOrganize: (ids, wanted) => void organizing.organize(ids, wanted, ids.length === 1 && wanted.action === "pin"),
    onSnoozeThreads: organizing.openSnooze,
    onMoveThreads: organizing.openMove,
    onTurnIntoProject: turnIntoProject,
    onOrderPinned: (ids) => void organizing.orderPinned(ids),
    onArrangeProjects: (changes) => void organizing.arrange(changes),
    onStopThreads: (ids) => ids.forEach((id) => void handleStopThread(id)),
    onExportThreads: (ids) => void handleExportThreads(ids),
    onStopThread: (tid) => void handleStopThread(tid),
    onRestoreThread: (tid) => handleRestoreThread(tid),
    onDeleteThread: (tid) => handleDeleteThread(tid),
    onCopyThreadLink: (tid) => void copyText(threadUrl(tid), "Link copied"),
    onOpenInSplit: alone ? undefined : (t) => openInSplit(t.id),
    onLead: (t, leader) => void handleLead(t, leader),
    onForkThread: (t) => void handleForkThread(t),
    onExportThread: (t) => void handleExportThread(t),
    onOpenOrganizer: () => leaveNav(() => setShowOrganizer(true)),
    onOpenAutomations: () => leaveNav(() => setShowAutomations(true)),
    onOpenUpdates: () => leaveNav(() => openSettingsTab("updates")),
    onOpenSettings: () => leaveNav(() => openSettingsTab("appearance")),
    onCollapseSidebar: toggleSidebar,
    onEditProjectIcon: (proj) => setIconPickerProject(proj),
  });

  return { leaveNav, masterOn, sidebarOn };
}
