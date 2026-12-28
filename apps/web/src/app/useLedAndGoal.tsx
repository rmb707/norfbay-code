import { useMemo } from "react";
import { GoalLine } from "../components/Goal";
import { useSuggestion } from "../composer/useSuggestion";
import { LedPanel } from "../components/LedPanel";
import type { ModelCatalog } from "../components/ModelRouteSelect";
import { readTurnMeta } from "../turnFailure";
import { useStableHandlers, type HandlerProps } from "../hooks/useStableHandlers";
import { NONE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useModels } from "./useModels";
import type { useNavigation } from "./useNavigation";
import type { usePlan } from "./usePlan";
import type { useSend } from "./useSend";
import type { useThreadControl } from "./useThreadControl";
import type { useCompactAndGoal } from "./useCompactAndGoal";
import type { useProjectWork } from "./useProjectWork";
import type { useQuestions } from "./useQuestions";

/** The suggestion, the threads under this one, and the goal line. */
export function useLedAndGoal({
  notify, selectedThreadId, sys, modelsByProvider, insertIntoComposer, activeThread, timeline, turnRunning, between,
  queuedThoughts, showFeed, activeThreadTreeNode, ensureModels, openById, handleSelectLane, goal, handleStopThread,
  handleRouteOfLed, handleLead, handleGoal, handleGoalLimit, handleDecideApproval, answerTurn,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys" | "modelsByProvider"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "timeline" | "turnRunning" | "between" | "queuedThoughts" | "showFeed"> &
  Pick<ReturnType<typeof useRoute>, "activeThreadTreeNode"> &
  Pick<ReturnType<typeof useModels>, "ensureModels"> &
  Pick<ReturnType<typeof useNavigation>, "openById" | "handleSelectLane"> &
  Pick<ReturnType<typeof usePlan>, "goal"> &
  Pick<ReturnType<typeof useSend>, "handleStopThread"> &
  Pick<ReturnType<typeof useThreadControl>, "handleRouteOfLed" | "handleLead"> &
  Pick<ReturnType<typeof useCompactAndGoal>, "handleGoal" | "handleGoalLimit"> &
  Pick<ReturnType<typeof useProjectWork>, "handleDecideApproval"> &
  Pick<ReturnType<typeof useQuestions>, "answerTurn">) {
  const lastItem = timeline.findLast((item) => (item.role === "assistant" || item.role === "user") && item.content.trim());
  const lastMeta = useMemo(() => (lastItem?.role === "assistant" ? readTurnMeta(lastItem.metadata_json) : null), [lastItem]);
  const planReady = !turnRunning && lastMeta?.mode === "plan" && !lastMeta.failure && !lastMeta.interrupted;
  const isFree = !turnRunning && !between && !planReady && queuedThoughts.length === 0 && goal?.status !== "active" && activeThreadTreeNode?.live_status !== "input";
  const suggestion = useSuggestion(activeThread?.id ?? null, isFree && lastItem?.role === "assistant" ? lastItem.id : null);
  const ledOn = useStableHandlers<HandlerProps<typeof LedPanel>>({
    onFeed: showFeed,
    onOpen: (thread) => openById(thread.id),
    onStop: (ids) => ids.forEach((id) => void handleStopThread(id)),
    onAnswer: answerTurn,
    onDecide: handleDecideApproval,
    onRoute: (thread, route) => void handleRouteOfLed(thread, route),
    onRelease: (thread) => void handleLead(thread, null),
    onSelectLane: handleSelectLane,
    onNotify: notify,
  });
  const ledCatalog = useMemo<ModelCatalog>(
    () => ({ providers: sys?.providers ?? NONE, modelsByProvider, governance: sys?.model_governance, onEnsureModels: ensureModels }),
    [sys?.providers, sys?.model_governance, modelsByProvider],
  );
  const goalOn = useStableHandlers<HandlerProps<typeof GoalLine>>({
    onAct: (what) => void handleGoal(selectedThreadId, what),
    onLimit: (limit) => void (selectedThreadId && handleGoalLimit(selectedThreadId, limit)),
    onEdit: () => insertIntoComposer(`/goal ${goal?.text}`),
  });
  // Kept as it is while a reply streams in, so the message box is not drawn again for every word.
  const goalLine = useMemo(() => goal && <GoalLine key={goal.id} goal={goal} running={turnRunning} {...goalOn} />, [goal, turnRunning]);

  return { planReady, suggestion, ledOn, ledCatalog, goalLine };
}
