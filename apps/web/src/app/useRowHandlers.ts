import { useMemo } from "react";
import { api, errorText } from "../api";
import { openAgents } from "../codingAgents";
import { writtenByPerson } from "../threadTimeline";
import { ComposerDock } from "../components/ComposerDock";
import type { SettingsSection } from "../components/SettingsModal";
import { projectName } from "../modelLabels";
import { useStableHandlers, type HandlerProps } from "../hooks/useStableHandlers";
import { TimelineRow } from "../components/TimelineRow";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useThreadActions } from "./useThreadActions";
import type { useWorktree } from "./useWorktree";
import type { useModels } from "./useModels";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";
import type { useNewThread } from "./useNewThread";
import type { useSideViews } from "./useSideViews";
import type { usePlan } from "./usePlan";
import type { useRouteSettings } from "./useRouteSettings";
import type { useSend } from "./useSend";
import type { useCompactAndGoal } from "./useCompactAndGoal";
import type { useProjectWork } from "./useProjectWork";

/** What a message and the message box can ask for. */
export function useRowHandlers({
  notify, setEditTarget, setTryAgainTarget, openSettingsTab, setShowCrew, setCompareRequest, selectedProjectId, selectedThreadId,
  threadState, setTree, tree, insertIntoComposer, openPanel, activeState, activeThread, timeline, turnRunning, scroll,
  isMasterView, providerId, handleForkThread, handleBtw, setBtwByThread, handleToggleWorkspaceMode, workIn, isAddedAgent,
  handlePolicyChange, handleProjectSandboxChange, handleSandboxPortsChange, handleThreadSandboxChange, handleRouteChange,
  handleMaxTokensChange, handleContextWindowChange, ensureModels, refreshShown, handleSelectLane, handleNewThread,
  openDiffInspector, handleModeChange, handleStartBuilding, askAgent, handleTakeBack, handleSend, openModelPicker,
  handleSteerThread, handleQueueMessage, handleStopThread, handleDispatchSubagent, handleEditQueued, handleStopAndSend,
  handleCompactThread, handleCancelCompactThread, handleToggleAutoCompact, handleRollover,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "setEditTarget" | "setTryAgainTarget" | "openSettingsTab" | "setShowCrew" | "setCompareRequest"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId" | "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "threadState" | "setTree" | "tree"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer" | "openPanel"> &
  Pick<ReturnType<typeof useShownThread>, "activeState" | "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "timeline" | "turnRunning" | "scroll" | "isMasterView"> &
  Pick<ReturnType<typeof useRoute>, "providerId"> &
  Pick<ReturnType<typeof useThreadActions>, "handleForkThread" | "handleBtw" | "setBtwByThread"> &
  Pick<ReturnType<typeof useWorktree>, "handleToggleWorkspaceMode" | "workIn"> &
  Pick<
    ReturnType<typeof useRouteSettings>,
    "isAddedAgent" | "handlePolicyChange" | "handleProjectSandboxChange" | "handleSandboxPortsChange"
    | "handleThreadSandboxChange" | "handleRouteChange" | "handleMaxTokensChange" | "handleContextWindowChange"
  > &
  Pick<ReturnType<typeof useModels>, "ensureModels"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane"> &
  Pick<ReturnType<typeof useNewThread>, "handleNewThread"> &
  Pick<ReturnType<typeof useSideViews>, "openDiffInspector"> &
  Pick<ReturnType<typeof usePlan>, "handleModeChange" | "handleStartBuilding"> &
  Pick<
    ReturnType<typeof useSend>,
    "askAgent" | "handleTakeBack" | "handleSend" | "openModelPicker" | "handleSteerThread" | "handleQueueMessage"
    | "handleStopThread" | "handleDispatchSubagent" | "handleEditQueued" | "handleStopAndSend"
  > &
  Pick<ReturnType<typeof useCompactAndGoal>, "handleCompactThread" | "handleCancelCompactThread" | "handleToggleAutoCompact"> &
  Pick<ReturnType<typeof useProjectWork>, "handleRollover">) {
  /** The message that a reply answers. */
  const promptOf = (replyId: string) => {
    const at = timeline.findIndex((x) => x.id === replyId);
    return timeline.slice(0, at).findLast(writtenByPerson)?.content.trim();
  };
  const rowOn = useStableHandlers<HandlerProps<typeof TimelineRow>>({
    onInspectLane: async (laneId) => {
      if (!activeState) return;
      try {
        const res = await api.laneTimeline(activeState.project.id, laneId);
        handleSelectLane(res.lane);
      } catch (err) {
        notify(`Could not open that agent: ${errorText(err)}`, { tone: "danger" });
      }
    },
    onReusePrompt: insertIntoComposer,
    onAnswerAgent: askAgent,
    onForkHere: activeThread ? (itemId) => void handleForkThread(activeThread, itemId) : undefined,
    onEditHere: turnRunning || !activeThread ? undefined : setEditTarget,
    onTakeBack: (item, edit) => void handleTakeBack(item, edit),
    onRegenerate: turnRunning
      ? undefined
      : (itemId) => {
          const prompt = promptOf(itemId);
          if (prompt) void handleSend(prompt);
        },
    onOtherModel: turnRunning || !activeThread ? undefined : setTryAgainTarget,
    onFixTurn: (fix) => {
      if (fix === "compact") void handleCompactThread();
      else if (fix === "changes") openPanel("diff");
      else if (fix === "model") openModelPicker();
      else if (fix === "providers" && isAddedAgent(providerId)) openAgents(providerId);
      else openSettingsTab(fix, undefined, fix === "usage" ? "Spending limits" : undefined);
    },
    onNotify: (message) => notify(message, { tone: "danger" }),
  });
  const retry = turnRunning ? null : threadState?.retry;
  const retryOn = useStableHandlers({
    onNow: () => {
      if (activeThread) void api.tryNow(activeThread.id).catch((err) => notify(`It could not go on: ${errorText(err)}`, { tone: "danger" })).finally(() => void refreshShown());
    },
    onStop: () => {
      if (activeThread) void api.stopTrying(activeThread.id).catch((err) => notify(`It could not be stopped: ${errorText(err)}`, { tone: "danger" })).finally(() => void refreshShown());
    },
  });
  const waiting = useMemo(() => retry ? { retry, ...retryOn } : undefined, [retry?.at, retry?.reason]);
  const composerOn = useStableHandlers<HandlerProps<typeof ComposerDock>>({
    onScrollTimelinePage: (dir) => {
      const el = scroll.element.current;
      if (!el) return;
      scroll.hold();
      const calm = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      el.scrollBy({ top: dir * Math.max(240, el.clientHeight * 0.72), behavior: calm ? "auto" : "smooth" });
    },
    onDismissNeedsInput: activeThread
        ? () => {
            void api.ackThread(activeThread.id, true).catch(() => {});
            setTree((prev) =>
              prev.map((node) => ({
                ...node,
                threads: node.threads.map((tn) =>
                  tn.thread.id === activeThread.id
                    ? { ...tn, live_status: "idle", live_detail: null }
                    : tn,
                ),
              })),
            );
          }
        : undefined,
    onPolicyChange: (p) => void handlePolicyChange(p),
    // The sandbox is on this computer.
    onProjectSandboxChange: activeThread?.runs_on ? undefined : (m) => void handleProjectSandboxChange(m),
    onSandboxPortsChange: (ports) => void handleSandboxPortsChange(ports),
    onThreadSandboxChange: activeThread ? (m) => void handleThreadSandboxChange(m) : undefined,
    onOpenDiff: openDiffInspector,
    onRolloverEpoch: isMasterView ? () => void handleRollover() : undefined,
    onNewThread: selectedProjectId ? () => void handleNewThread(selectedProjectId) : undefined,
    onJumpBottom: scroll.follow,
    onNotify: notify,
    onOpenProviders: () => openSettingsTab("providers"),
    onEnsureModels: ensureModels,
    onRouteChange: (p, m, e, s) => void handleRouteChange(p, m, e, s),
    onModeChange: (next, own) => void handleModeChange(next, own),
    onStartBuilding: (note) => void handleStartBuilding(note),
    onMaxTokensChange: (p, m, t) => void handleMaxTokensChange(p, m, t),
    onContextWindowChange: activeThread ? (ctx) => void handleContextWindowChange(ctx) : undefined,
    onSubmit: (text) => handleSend(text),
    onBtw: (question) => handleBtw(question),
    onDismissBtw: (btwId) => {
      if (!activeThread) return;
      setBtwByThread((prev) => ({
        ...prev,
        [activeThread.id]: (prev[activeThread.id] ?? []).filter((x) => x.id !== btwId),
      }));
    },
    onDismissAllBtw: () => {
      if (!activeThread) return;
      setBtwByThread((prev) => ({ ...prev, [activeThread.id]: [] }));
    },
    onWorkspaceModeChange: (mode) => void handleToggleWorkspaceMode(mode),
    onEnvironmentChange: async (place) => {
      if (activeThread) await workIn(activeThread, place);
    },
    onSteer: (text) => handleSteerThread(text),
    onQueue: (text) => handleQueueMessage(text),
    onStop: activeThread ? () => void handleStopThread(activeThread.id) : undefined,
    onDispatchSubagent: handleDispatchSubagent,
    onShowAgents: () => setShowCrew(true),
    onOpenSettings: (section: SettingsSection, setting?: string) => openSettingsTab(section, undefined, setting),
    onEditQueued: (message) => void handleEditQueued(message),
    onListThreads: () =>
      tree.flatMap(({ project, threads }) =>
        threads
          .filter(({ thread }) => thread.id !== selectedThreadId)
          .map(({ thread }) => ({
            id: thread.id,
            title: thread.title,
            project: projectName(project.title),
            here: project.id === selectedProjectId,
            updatedAt: thread.updated_at,
          })),
      ),
    onStopAndSend: (text) => handleStopAndSend(text),
    onCompare: (text, onSent) => setCompareRequest({ text, onSent }),
    onCompact: activeThread ? () => void handleCompactThread() : undefined,
    onCancelCompact: activeThread ? () => void handleCancelCompactThread() : undefined,
    onToggleAutoCompact: (on) => void handleToggleAutoCompact(on),
  });

  return { promptOf, rowOn, waiting, composerOn };
}
