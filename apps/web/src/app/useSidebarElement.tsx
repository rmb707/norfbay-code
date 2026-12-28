import { ErrorBoundary } from "../components/ErrorBoundary";
import { pendingUpdatesLabel } from "../components/SettingsRows";
import { Sidebar } from "../components/Sidebar";
import { PANE } from "./shell";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useViewAddress } from "./useViewAddress";
import type { useThemeAndZoom } from "./useThemeAndZoom";
import type { useSidebarHandlers } from "./useSidebarHandlers";
import type { useUpdateNote } from "./useUpdateNote";

/** The sidebar, as a column or in its drawer. */
export function useSidebarElement({
  updates, selectedThreadId, selectedProjectId, selectedLaneId, tree, profiles, activeProfileId, clusterDevices,
  defaultThreadHost, sys, arrangement, sidebarWidth, workspaceLoaded, zoom, sidebarOn, masterOn, noteInSidebar, updateNote,
}: Pick<ReturnType<typeof useDialogs>, "updates"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadId" | "selectedProjectId" | "selectedLaneId"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "tree" | "profiles" | "activeProfileId" | "clusterDevices" | "defaultThreadHost" | "sys" | "arrangement"
  > &
  Pick<ReturnType<typeof useLayout>, "sidebarWidth"> &
  Pick<ReturnType<typeof useViewAddress>, "workspaceLoaded"> &
  Pick<ReturnType<typeof useThemeAndZoom>, "zoom"> &
  Pick<ReturnType<typeof useSidebarHandlers>, "sidebarOn" | "masterOn"> &
  Pick<ReturnType<typeof useUpdateNote>, "noteInSidebar" | "updateNote">) {
  const sidebar = PANE ? null : (
    <ErrorBoundary scope="panel" label="The sidebar" resetKey={selectedThreadId}>
    <Sidebar
      nodes={tree}
      profiles={profiles}
      activeProfileId={activeProfileId}
      clusterDevices={clusterDevices}
      defaultThreadHost={defaultThreadHost}
      sys={sys}
      loaded={workspaceLoaded}
      selectedThreadId={selectedThreadId}
      selectedProjectId={selectedProjectId}
      selectedLaneId={selectedLaneId}
      arrangement={arrangement}
      width={sidebarWidth}
      zoom={zoom}
      pendingUpdates={pendingUpdatesLabel(updates)}
      note={noteInSidebar ? updateNote : undefined}
      {...sidebarOn}
      {...masterOn}
    />
    </ErrorBoundary>
  );

  return { sidebar };
}
