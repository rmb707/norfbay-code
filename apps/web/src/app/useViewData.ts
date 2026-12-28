import { useEffect, useMemo } from "react";
import type { ComposerContextStats } from "../components/ComposerDock";
import { keepsSizeToItself, makesOwnRoom, savedContext } from "../contextSize";
import { windowSizes } from "../contextWindows";
import { readTurnMeta } from "../turnFailure";
import { projectName } from "../modelLabels";
import { isLaneActive, NONE } from "./shell";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useWorktree } from "./useWorktree";
import type { useModels } from "./useModels";
import type { useNoteSearch } from "./useNoteSearch";

/** Numbers and lists that the open view shows, worked out from its state. */
export function useViewData({
  selectedLaneId, activeLaneData, sys, modelsByProvider, tree, activeState, activeStageKey, activeThread, scroll, timeline,
  setViewportItemId, visibleTimelineCount, isMasterView, activeStreaming, providerId, worktreeStatusByThread, ensureModels,
  cardDraft,
}: Pick<ReturnType<typeof useSelection>, "selectedLaneId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "activeLaneData" | "sys" | "modelsByProvider" | "tree"> &
  Pick<ReturnType<typeof useShownThread>, "activeState" | "activeStageKey" | "activeThread"> &
  Pick<
    ReturnType<typeof useTimeline>,
    "scroll" | "timeline" | "setViewportItemId" | "visibleTimelineCount" | "isMasterView" | "activeStreaming"
  > &
  Pick<ReturnType<typeof useRoute>, "providerId"> &
  Pick<ReturnType<typeof useWorktree>, "worktreeStatusByThread"> &
  Pick<ReturnType<typeof useModels>, "ensureModels"> &
  Pick<ReturnType<typeof useNoteSearch>, "cardDraft">) {
  const cardText = cardDraft ?? activeState?.radar.obsidian_card?.markdown ?? "";
  const openFindings = useMemo(
    () => (activeState?.findings ?? []).filter((f) => f.status === "open"),
    [activeState?.findings],
  );
  const pendingApprovals = activeState?.approvals ?? [];

  // Zero-layout-thrash IntersectionObserver tracking topmost visible timeline item for minimap tick
  useEffect(() => {
    const root = scroll.element.current;
    if (!root || timeline.length === 0) return;
    const visible = new Set<string>();
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const id = entry.target.getAttribute("data-timeline-item-id");
          if (!id) continue;
          if (entry.isIntersecting) visible.add(id);
          else visible.delete(id);
        }
        if (visible.size > 0) {
          for (const it of timeline) {
            if (visible.has(it.id)) {
              setViewportItemId(it.id);
              break;
            }
          }
        }
      },
      { root, rootMargin: "-64px 0px -60% 0px", threshold: 0 },
    );
    const nodes = root.querySelectorAll<HTMLElement>("[data-timeline-item-id]");
    nodes.forEach((n) => io.observe(n));
    return () => io.disconnect();
  }, [activeStageKey, timeline, visibleTimelineCount]);
  // Only the helpers this chat asked for. Ones nobody asked for by name belong to the project's main chat.
  const [activeLanes, finishedLanes] = useMemo(() => {
    const mine = (activeState?.lanes ?? []).filter(
      (lane) => !activeThread || (lane.parent_thread_id ? lane.parent_thread_id === activeThread.id : isMasterView),
    );
    const finished = mine.filter((lane) => !isLaneActive(lane)).sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    return [mine.filter(isLaneActive), finished.slice(0, 12)];
  }, [activeState?.lanes, activeThread?.id, isMasterView]);
  /** The task of each named agent, by the last answer to it: what it changed can be added from there. */
  const taskAnswered = useMemo(() => {
    const last = new Map(timeline.filter((item) => item.role === "receipt").map((item) => [readTurnMeta(item.metadata_json).lane_id, item.id]));
    return new Map((activeState?.lanes ?? []).filter((lane) => lane.crew_id && last.has(lane.id)).map((lane) => [last.get(lane.id)!, lane]));
  }, [timeline, activeState?.lanes]);
  const viewedLane = selectedLaneId ? activeLaneData?.lane ?? null : null;
  const laneApprovals = viewedLane
    ? pendingApprovals.filter((a) => a.lane_id === viewedLane.id)
    : [];

  const measuredContext = useMemo(
    () => activeStreaming?.context ?? savedContext(activeState?.timeline ?? NONE),
    [activeStreaming?.context, activeState?.timeline],
  );
  const isReplying = Boolean(activeStreaming);
  const contextStats = useMemo<ComposerContextStats | null>(() => {
    if (!activeState) return null;
    const mdl = activeThread?.model ?? activeState.project.default_model;
    const provider = sys?.providers.find((p) => p.id === providerId);
    const discovered = modelsByProvider[providerId]?.find((m) => m.id === mdl || m.id === mdl.replace(/^[^/]+\//, ""));
    const threadCtxOverride = activeThread?.context_window_override;
    const wholeWindow =
      threadCtxOverride && threadCtxOverride >= 4096
        ? threadCtxOverride
        : measuredContext && measuredContext.window >= 4096
          ? measuredContext.window
          : (discovered?.context_window ?? 0); // Nothing is shown for a size nobody told us.
    // Claude Code sums up a conversation long before a window of a million tokens is full. That is when it is full for the person.
    const sumsUpAt = measuredContext?.sums_up_at ?? 0;
    const sumsUpEarly = sumsUpAt > 0 && (wholeWindow === 0 || sumsUpAt < wholeWindow);
    const contextWindow = sumsUpEarly ? sumsUpAt : wholeWindow;
    const tokensUsed = measuredContext?.tokens ?? 0;
    const pack = activeState.context_pack;
    const instructionTokens = Math.min(
      tokensUsed,
      Math.max(0, pack.estimated_prefix_tokens ?? 0) + Math.max(0, pack.estimated_dynamic_tokens ?? 0),
    );
    return {
      tokensUsed,
      instructionTokens,
      cachedTokens: measuredContext?.cached ?? 0,
      contextWindow,
      largerWindow: sumsUpEarly && wholeWindow > 0 ? wholeWindow : undefined,
      offersMore: windowSizes(discovered, provider).some((size) => size > contextWindow * 1.2 && size !== threadCtxOverride),
      makesOwnRoom: makesOwnRoom(provider?.driver),
      keepsSizeToItself: !measuredContext && !isReplying && keepsSizeToItself(activeState.timeline),
    };
  }, [activeState, activeThread, measuredContext, isReplying, modelsByProvider, providerId, sys?.providers]);

  const projectChoices = useMemo(() => tree.map((n) => ({ id: n.project.id, title: projectName(n.project.title) })), [tree]);
  const modelCatalog = {
    providers: sys?.providers ?? [],
    modelsByProvider,
    governance: sys?.model_governance,
    onEnsureModels: ensureModels,
  };

  const git = activeState?.radar.git;
  const ownCopy = activeThread?.worktree_path ? (worktreeStatusByThread[activeThread.id] ?? null) : undefined;
  const diffStats = useMemo(() => {
    // The numbers of the project folder say nothing about a thread that works in its own copy.
    if (ownCopy !== undefined) {
      return ownCopy?.changed_files.length
        ? { filesChanged: ownCopy.changed_files.length, additions: ownCopy.lines_added, deletions: ownCopy.lines_deleted, branch: ownCopy.branch }
        : null;
    }
    if (!git?.is_git_repo) return null;
    const filesChanged = git.changed_files ?? git.dirty_count;
    const additions = git.lines_added ?? 0;
    const deletions = git.lines_deleted ?? 0;
    if (!(filesChanged > 0 || additions > 0 || deletions > 0)) return null;
    return { filesChanged, additions, deletions, branch: git.branch || undefined };
  }, [git, ownCopy]);

  return {
    cardText, openFindings, pendingApprovals, activeLanes, finishedLanes, taskAnswered, laneApprovals, contextStats,
    projectChoices, modelCatalog, diffStats,
  };
}
