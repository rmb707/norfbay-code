import { Bell, BellOff } from "lucide-react";
import { MenuItem } from "../components/RowMenu";
import { toggleMute, useAlerts } from "./alerts";

/** In the menu of a thread, or of a project when there is no thread. */
export function MuteItem({ projectId, threadId }: { projectId: string; threadId?: string }) {
  const alerts = useAlerts();
  if (!alerts) return null;
  const projectIsMuted = alerts.muted_projects.some((project) => project.id === projectId);
  const muted = threadId ? alerts.muted_threads.some((thread) => thread.id === threadId) : projectIsMuted;
  const byProject = !!threadId && projectIsMuted;
  return (
    <MenuItem
      icon={muted ? Bell : BellOff}
      data-mute={String(!muted)}
      disabled={byProject}
      hint={byProject ? "Its project is muted" : undefined}
      onSelect={() => void toggleMute([threadId ? { thread_id: threadId } : { project_id: projectId }], !muted)}
    >
      {muted ? "Unmute" : "Mute"}
    </MenuItem>
  );
}
