import { useEffect } from "react";
import { api, errorText } from "../api";
import { deleteProject } from "../components/DeleteForGood";
import { buildDeepLink } from "../deepLinks";
import { keepAddress } from "../backButton";
import { promoteProjectMaster } from "../masterApi";
import { projectName } from "../modelLabels";
import { tellRuleRuns } from "../threadRules";
import type { Project, Thread } from "../types";
import { saveSetting, PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useShownThread } from "./useShownThread";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";

/** Master, pin, name, profile and removal of a project. */
export function useProjectActions({
  notify, selectionEpochRef, selectedProjectIdRef, setActiveProfileId, activeProfileId, editProject, profiles, treeRef, tree,
  setProfiles, change, select, activeThread, refreshAll, openThread, closePane,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectionEpochRef" | "selectedProjectIdRef"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "setActiveProfileId" | "activeProfileId" | "editProject" | "profiles" | "treeRef" | "tree" | "setProfiles"
  > &
  Pick<ReturnType<typeof useFetching>, "change" | "select"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "openThread" | "closePane">) {
  const handleSelectProfile = async (profileId: string | null) => {
    try {
      await change(
        () => setActiveProfileId(profileId),
        () => api.setActiveProfile(profileId),
      );
    } catch (e) {
      setActiveProfileId(activeProfileId);
      notify(`Could not switch the profile: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleMoveProjectProfile = async (projectId: string, profileId: string | null) => {
    try {
      await change(
        () => editProject(projectId, { profile_id: profileId }),
        () => api.setProjectProfile(projectId, profileId),
      );
      const label = profileId
        ? profiles.find((p) => p.id === profileId)?.name ?? profileId
        : "Unassigned";
      notify(`Moved project to ${label}`);
    } catch (e) {
      notify(`Could not move the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleToggleMaster = async (pid: string, enable: boolean) => {
    const epoch = selectionEpochRef.current;
    try {
      if (enable) {
        const res = await api.enableMaster(pid);
        if (selectionEpochRef.current === epoch) openThread(res.thread);
        void refreshAll();
        notify("Master agent turned on");
      } else {
        await api.disableMaster(pid);
        if (selectionEpochRef.current === epoch && activeThread?.project_id === pid && activeThread.kind === "master") {
          select(pid, null);
        }
        await refreshAll();
        notify("Master agent turned off. Its thread is kept.");
      }
    } catch (e) {
      notify(`Could not turn Master ${enable ? "on" : "off"}: ${errorText(e)}`, { tone: "danger" });
    }
  };

  /** Makes a thread the project's Master, or opens the one that the project has or gets. */
  const handleMakeMaster = async (pid: string, thread?: Thread) => {
    const before = treeRef.current.find((n) => n.project.id === pid)?.threads.find((tn) => tn.thread.kind === "master")?.thread;
    const epoch = selectionEpochRef.current;
    try {
      const { thread: master, leadsOnly } = await promoteProjectMaster(pid, thread?.id);
      if (selectionEpochRef.current === epoch) openThread(master);
      void refreshAll();
      if (leadsOnly) return notify(`“${master.title}” leads other threads now. Update NB Code to make it the project's Master.`);
      notify(thread ? `“${master.title}” is the Master of this project now` : "This project has a Master now", {
        ...(before && before.id !== master.id && { actionLabel: "Undo", onAction: () => void handleMakeMaster(pid, before) }),
      });
    } catch (e) {
      notify(`Could not make it the Master: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleTogglePin = async (pid: string, pinned: boolean) => {
    try {
      await change(
        () => editProject(pid, { pinned }),
        () => api.pinProject(pid, pinned),
      );
    } catch (e) {
      notify(`Could not ${pinned ? "pin" : "unpin"} the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleRenameProject = async (pid: string, title: string) => {
    try {
      await change(
        () => editProject(pid, { title }),
        () => api.renameProject(pid, title),
      );
    } catch (e) {
      notify(`Could not rename the project: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleHideProject = async (project: Project) => {
    const busy = tree.find((n) => n.project.id === project.id)?.threads.some((tn) => tn.live_status === "working");
    if (busy) {
      notify("An agent is still working in this project. Stop it first, then hide the project.");
      return;
    }
    const setHidden = async (hidden: boolean) => {
      try {
        await api.hideProject(project.id, hidden);
      } catch (e) {
        notify(`Could not ${hidden ? "hide" : "show"} the project: ${errorText(e)}`);
        return false;
      }
      if (hidden && selectedProjectIdRef.current === project.id) select(null, null);
      await refreshAll();
      return true;
    };
    if (await setHidden(true)) {
      notify(`${projectName(project.title)} is hidden. Organize projects brings it back.`, {
        actionLabel: "Undo",
        onAction: () => void setHidden(false),
      });
    }
  };

  const handleDeleteProject = async (project: Project, fromDisk: boolean) => {
    const threads = treeRef.current.find((n) => n.project.id === project.id)?.threads ?? [];
    const done = await deleteProject(project, fromDisk);
    threads.forEach((tn) => closePane(tn.thread.id));
    if (selectedProjectIdRef.current === project.id) {
      select(null, null);
      // Nothing leads back to it when the window is opened again.
      saveSetting("nb-code:last-selection", "null");
      keepAddress(window.history.state, buildDeepLink({}));
    }
    await refreshAll();
    notify(done);
  };

  // What the rules did while no window was open.
  useEffect(() => {
    if (!PANE) void tellRuleRuns(notify).catch(() => {});
  }, []);

  const handleQuickCreateProfile = async (body: { name: string; icon: string; color: string }) => {
    try {
      const res = await api.saveProfile(body);
      setProfiles(res.profiles);
      setActiveProfileId(res.profile.id);
      await api.setActiveProfile(res.profile.id);
      notify(`Created profile "${res.profile.name}"`);
    } catch (e) {
      notify(`Could not create the profile: ${errorText(e)}`, { tone: "danger" });
    }
  };

  return {
    handleSelectProfile, handleMoveProjectProfile, handleToggleMaster, handleMakeMaster, handleTogglePin, handleRenameProject,
    handleHideProject, handleDeleteProject, handleQuickCreateProfile,
  };
}
