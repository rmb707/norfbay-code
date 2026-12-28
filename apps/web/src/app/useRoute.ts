import { useMemo } from "react";
import { projectName } from "../modelLabels";
import type { SandboxMode } from "../types";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";

/** Who leads the thread, and the model, mode and sandbox of its next message. */
export function useRoute({
  selectedThreadId, selectedProjectId, tree, nextThread, activeThread, activeState, isMasterView,
}: Pick<ReturnType<typeof useSelection>, "selectedThreadId" | "selectedProjectId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "tree" | "nextThread"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread" | "activeState"> &
  Pick<ReturnType<typeof useTimeline>, "isMasterView">) {
  const activeThreadTreeNode = useMemo(
    () => tree.flatMap((n) => n.threads).find((tn) => tn.thread.id === selectedThreadId) ?? null,
    [tree, selectedThreadId],
  );
  const routeThread = activeThread ?? activeThreadTreeNode?.thread;
  const leader = useMemo(
    () => (routeThread?.led_by && tree.flatMap((n) => n.threads).find((tn) => tn.thread.id === routeThread.led_by)?.thread) || null,
    [tree, routeThread?.led_by],
  );
  const chatName = isMasterView ? "Master" : (activeThread?.title ?? "");
  const leaderName = leader?.kind === "master" ? "Master" : (leader?.title ?? "");
  const routeProject =
    activeState?.project ?? tree.find((n) => n.project.id === selectedProjectId)?.project;
  const providerId = routeThread?.provider_id ?? routeProject?.default_provider ?? "fleet-local";
  /** Before anything is open nobody has chosen a model, so the daemon does. */
  const hasRoute = Boolean(routeThread ?? routeProject);
  const model = routeThread?.model ?? routeProject?.default_model ?? "local-coder";
  const effort = routeThread?.effort ?? routeProject?.default_effort ?? "xhigh";
  const { mode, agent_mode: agentMode, speed } = routeThread ?? nextThread;
  const policy = routeProject?.autonomy_policy ?? "propose";
  const projectSandboxMode: SandboxMode = routeProject?.sandbox_mode ?? "off";
  const threadSandboxOverride: SandboxMode | null = routeThread?.sandbox_mode || null;
  /** What is being opened, in words, while its contents are on the way. */
  const openingName = [
    routeProject && projectName(routeProject.title),
    routeThread && (routeThread.kind === "master" ? "Master" : routeThread.title),
  ]
    .filter(Boolean)
    .join(" · ");

  return {
    activeThreadTreeNode, leader, chatName, leaderName, routeProject, providerId, hasRoute, model, effort, speed, mode, agentMode,
    policy, projectSandboxMode, threadSandboxOverride, openingName,
  };
}
