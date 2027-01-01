import type { ApprovalRequest } from "../types";
import { useMemo, useState } from "react";
import { readTurnMeta } from "../turnFailure";
import { formatMoment } from "../automationSchedule";
import { ArrowDown, Repeat2, ShieldAlert } from "lucide-react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { hasOlderMessages } from "../threadTimeline";
import { usePhone } from "../hooks/usePhone";
import { ComposerDock, ReviewChanges } from "../components/ComposerDock";
import { ApprovalReason } from "../components/ApprovalReason";
import { BackgroundWork } from "../composer/BackgroundWork";
import { QueuedMessages } from "../composer/QueuedMessages";
import { UnsentMessages } from "../composer/UnsentMessages";
import { LedPanel } from "../components/LedPanel";
import { FlowLines } from "../components/master/FlowLines";
import { AnswerDraft, WorkspaceRoot } from "../components/MarkdownView";
import { ProjectHomeStage } from "../components/ProjectHomeStage";
import { BetweenReplies } from "../components/SummaryDivider";
import { CrewAtWork } from "../crew/CrewReply";
import { ThreadFindBar } from "../components/ThreadFindBar";
import { TimelineMinimap } from "../components/TimelineMinimap";
import { WorkActivityRail } from "../components/WorkActivityRail";
import { rowsOf } from "../workLog";
import { PlanCard } from "../components/PlanCard";
import { isNews, isTold, leads } from "../led";
import { projectName } from "../modelLabels";
import { NO_PROJECT } from "../noProject";
import { TimelineRow } from "../components/TimelineRow";
import { NONE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useThreadActions } from "./useThreadActions";
import type { useEventStream } from "./useEventStream";
import type { useNavigation } from "./useNavigation";
import type { useProjectActions } from "./useProjectActions";
import type { usePlan } from "./usePlan";
import type { useSend } from "./useSend";
import type { useThreadControl } from "./useThreadControl";
import type { useOutbox } from "./useOutbox";
import type { useCompactAndGoal } from "./useCompactAndGoal";
import type { useProjectWork } from "./useProjectWork";
import type { useViewData } from "./useViewData";
import type { useRowHandlers } from "./useRowHandlers";
import type { useQuestions } from "./useQuestions";
import type { useLedAndGoal } from "./useLedAndGoal";

function commandOf(approval: ApprovalRequest): string | undefined {
  try {
    // Shell requests carry the exact line. ACP helpers may pass an argument vector instead.
    const { command, args } = JSON.parse(approval.canonical_args_json);
    if (Array.isArray(command)) return JSON.stringify(command);
    if (typeof command === "string") return Array.isArray(args) && args.length ? JSON.stringify([command, ...args]) : command;
  } catch {
    // The full reason is still shown when an older server sends different arguments.
  }
}

/** The messages of the open thread and the message box. */
export function Conversation({
  loopReplyRef,
  notify, activeArenaId, setActiveArenaId, openSettingsTab, selectedThreadId, sys, threadState, modelsByProvider, setPanelOpen,
  setPanelTab, setWsSubTab, composerKey, activeState, activeThread, activeEnvironment, loadingOlderMessages, loadOlder,
  handleLoadEarlier, viewportItemId, scroll, isMasterView, led, feed, isQuiet, activeStreaming, turnRunning, between,
  readTimeline, visibleTimelineCount, findOpen, setFindOpen, setFindItemId, findItemId, setFindWords, findWords,
  jumpToTimelineItem, unsentHere, queuedThoughts, timeline, activeThreadTreeNode, chatName, routeProject, providerId, model,
  effort, speed, mode, agentMode, policy, projectSandboxMode, threadSandboxOverride, btwByThread, offline, outboxRef,
  handleSelectLane, openById, handleToggleMaster, planBusy, handleUpdatePlan, handleApprovePlan, handleRevisePlan,
  handlePlanStepStatus, plan, handleDeleteThought, handleEditQueued, handleDispatchQueuedThought, handleSendQueuedNow,
  handleStopBackground, takeOutUnsent, handleEditUnsent, compactingThreads, handleSweep, handleDecideApproval, pendingApprovals,
  activeLanes, taskAnswered, contextStats, diffStats, rowOn, waiting, composerOn, closedQuestion, lastReply, questionFor,
  planReady, suggestion, ledOn, ledCatalog, goalLine,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "activeArenaId" | "setActiveArenaId" | "openSettingsTab"> &
  Pick<ReturnType<typeof useSelection>, "selectedThreadId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys" | "threadState" | "modelsByProvider"> &
  Pick<ReturnType<typeof useLayout>, "setPanelOpen" | "setPanelTab" | "setWsSubTab"> &
  Pick<ReturnType<typeof useSidePanel>, "composerKey"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread" | "activeEnvironment"> &
  Pick<
    ReturnType<typeof useTimeline>,
    "loadingOlderMessages" | "loadOlder" | "handleLoadEarlier" | "viewportItemId" | "scroll" | "isMasterView" | "led"
    | "feed" | "isQuiet" | "activeStreaming" | "turnRunning" | "between" | "readTimeline" | "visibleTimelineCount"
    | "findOpen" | "setFindOpen" | "setFindItemId" | "findItemId" | "setFindWords" | "findWords" | "jumpToTimelineItem"
    | "unsentHere" | "queuedThoughts" | "timeline"
  > &
  Pick<
    ReturnType<typeof useRoute>,
    "activeThreadTreeNode" | "chatName" | "routeProject" | "providerId" | "model" | "effort" | "speed" | "mode"
    | "agentMode" | "policy" | "projectSandboxMode" | "threadSandboxOverride"
  > &
  Pick<ReturnType<typeof useThreadActions>, "btwByThread"> &
  Pick<ReturnType<typeof useEventStream>, "offline" | "outboxRef"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane" | "openById"> &
  Pick<ReturnType<typeof useProjectActions>, "handleToggleMaster"> &
  Pick<
    ReturnType<typeof usePlan>,
    "planBusy" | "handleUpdatePlan" | "handleApprovePlan" | "handleRevisePlan" | "handlePlanStepStatus" | "plan"
  > &
  Pick<
    ReturnType<typeof useSend>,
    "handleDeleteThought" | "handleEditQueued" | "handleDispatchQueuedThought" | "handleSendQueuedNow"
  > &
  Pick<ReturnType<typeof useThreadControl>, "handleStopBackground"> &
  Pick<ReturnType<typeof useOutbox>, "takeOutUnsent" | "handleEditUnsent"> &
  Pick<ReturnType<typeof useCompactAndGoal>, "compactingThreads"> &
  Pick<ReturnType<typeof useProjectWork>, "handleSweep" | "handleDecideApproval"> &
  Pick<ReturnType<typeof useViewData>, "pendingApprovals" | "activeLanes" | "taskAnswered" | "contextStats" | "diffStats"> &
  Pick<ReturnType<typeof useRowHandlers>, "rowOn" | "waiting" | "composerOn"> &
  Pick<ReturnType<typeof useQuestions>, "closedQuestion" | "lastReply" | "questionFor"> &
  Pick<ReturnType<typeof useLedAndGoal>, "planReady" | "suggestion" | "ledOn" | "ledCatalog" | "goalLine"> &
  {
  loopReplyRef?: (node: HTMLDivElement | null) => void;
  activeState: import("../types").ProjectStatePayload;
}) {
  const phone = usePhone();
  const isEmptyHeroStage = timeline.length === 0 && unsentHere.length === 0 && !activeStreaming;
  const unread = activeStreaming ? timeline.filter((item) => activeStreaming.unread.includes(item.id)) : NONE;
  const openQuestion = questionFor(activeThread);
  // The general preview ranks providers by quota. Loop routes also depend
  // on the worker role, so don't advertise a different model in this chat.
  const composerSystem = useMemo(() => {
    if (!loopReplyRef || !sys) return sys;
    return {
      ...sys, orchestrator_preview: null,
      providers: sys.providers.filter(p => p.id === "frontier-orchestrator" ||
        (p.provider_tier === "frontier" && !p.is_open_weight && !["fleet-local", "fleet-trustedrouter", "persistent-orchestrator"].includes(p.id))),
    };
  }, [sys, loopReplyRef]);
  const deck = activeThread && (led.length > 0 || leads(activeThread)) && !isEmptyHeroStage && (
    <LedPanel key={selectedThreadId} leader={activeThread} led={led} lanes={activeThreadTreeNode?.lanes ?? NONE} catalog={ledCatalog} feed={leads(activeThread) ? feed : undefined} {...ledOn} />
  );
  const context = phone && !isEmptyHeroStage && !!(deck || diffStats || scroll.away);
  const threadApprovals = pendingApprovals.filter(a => a.project_id === activeState.project.id &&
    !a.lane_id && (!a.thread_id || a.thread_id === activeThread?.id));
  // The phone keeps the decision in flow, above the same composer. Never displace a question or a draft.
  const pinned = phone && !isEmptyHeroStage && !openQuestion;
  const [deciding, setDeciding] = useState(false);
  const decide = async (id: string, allow: boolean) => {
    if (!pinned) return handleDecideApproval(id, allow);
    if (deciding) return;
    setDeciding(true);
    try {
      await handleDecideApproval(id, allow);
    } finally {
      setDeciding(false);
    }
  };
  const approvalCards = threadApprovals.length > 0 && (
    <div data-inline-approvals="true" className="space-y-2 pt-1">
      {threadApprovals.map((a) => (
        <div
          key={a.id}
          data-inline-approval-card={a.id}
          className="nb-glass-card rounded-[16px] border border-[var(--warning)]/40 bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] px-4 py-3 text-xs"
        >
          <div className="flex items-start gap-2.5">
            <span className="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[10px] bg-[var(--warning)]/15 text-[var(--warning)]">
              <ShieldAlert className="h-3.5 w-3.5" />
            </span>
            <div className="min-w-0 flex-1">
              <div className="font-semibold text-[var(--warning)]">Approval needed</div>
              <div className="mt-1 break-words tabular-nums text-[11px] text-[var(--fg)]">
                <ApprovalReason text={a.reason} command={phone ? commandOf(a) : undefined} />
              </div>
              {/* A blur would fold the empty composer and move this decision before click. */}
              <div className="mt-2.5 flex items-center gap-2" onMouseDown={pinned ? (e) => e.preventDefault() : undefined}>
                <button
                  type="button"
                  data-approve-resume={a.id}
                  disabled={pinned && deciding}
                  onClick={() => void decide(a.id, true)}
                  className="rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[11.5px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 active:scale-95"
                >
                  Approve and continue
                </button>
                <button
                  type="button"
                  data-deny-approval={a.id}
                  disabled={pinned && deciding}
                  onClick={() => void decide(a.id, false)}
                  className="rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95"
                >
                  Deny
                </button>
              </div>
            </div>
          </div>
        </div>
      ))}
    </div>
  );
  const renderComposer = (centeredMode: boolean) => (
    <ErrorBoundary scope="panel" label="The message box" resetKey={selectedThreadId}>
    <ComposerDock
      threadKey={activeThread?.id ?? `proj:${activeState.project.id}`}
      projectId={activeState.project.id}
      projectTitle={activeState.project.id === NO_PROJECT ? "" : projectName(activeState.project.title)}
      workspaceRoot={activeThread?.worktree_path || activeState.project.workspace_root}
      isMasterView={isMasterView}
      streaming={turnRunning}
      timeline={timeline}
      needsInput={Boolean(
        !turnRunning &&
          activeThreadTreeNode?.live_status === "input" &&
          !openQuestion &&
          closedQuestion !== `reply:${lastReply()?.id}`,
      )}
      queuedThoughts={queuedThoughts}
      providers={composerSystem?.providers ?? NONE}
      modelsByProvider={modelsByProvider}
      sys={composerSystem}
      providerId={providerId}
      model={model}
      effort={effort}
      speed={speed}
      mode={mode}
      agentMode={agentMode}
      planReady={planReady}
      policy={policy}
      projectSandboxMode={projectSandboxMode}
      threadSandboxOverride={threadSandboxOverride}
      sandboxStatus={sys?.sandbox ?? null}
      sandboxPorts={routeProject?.sandbox_ports}
      contextStats={contextStats}
      diffStats={phone && !centeredMode ? null : diffStats}
      showJumpBottom={!phone && scroll.away}
      floating={!centeredMode && !phone}
      centered={centeredMode}
      suggestion={suggestion}
      contextWindowOverride={activeThread?.context_window_override ?? null}
      question={centeredMode ? null : openQuestion}
      btwItems={(activeThread && btwByThread[activeThread.id]) || NONE}
      canToggleWorktree={Boolean(
        activeThread &&
          activeThread.kind !== "master" &&
          timeline.length === 0 &&
          activeState.project.id !== NO_PROJECT &&
          activeState.radar.git.is_git_repo,
      )}
      environment={activeEnvironment}
      canRent={Boolean(sys?.boat_configured)}
      compacting={between !== null || (!!activeThread && compactingThreads.has(activeThread.id))}
      compactPending={Boolean(threadState?.compact_pending)}
      between={between !== null}
      threadUsage={threadState?.usage}
      above={loopReplyRef ? <>
        {goalLine}
        <div ref={loopReplyRef} className="peer/retry empty:hidden" />
      </> : goalLine}
      worksIn={activeThread?.runs_on || undefined}
      {...composerOn}
    />
    </ErrorBoundary>
  );

  return (
  <WorkspaceRoot.Provider value={activeThread?.worktree_path || activeState.project.workspace_root}>
  <AnswerDraft.Provider value={composerKey() ?? null}>
    {findOpen && (
      <ThreadFindBar
        items={isQuiet ? readTimeline : timeline}
        scroller={scroll.element}
        hasOlder={threadState !== null && hasOlderMessages(threadState)}
        loadOlder={loadOlder}
        onFind={(itemId, words) => {
          setFindItemId(itemId);
          setFindWords(words);
          if (itemId) jumpToTimelineItem(itemId);
        }}
        onShow={scroll.show}
        onClose={() => setFindOpen(false)}
      />
    )}
    <div data-phone-context={context || undefined} className={context ? "nb-toolbar-glass" : "contents"}>
      {deck}
      {context && scroll.away && (
        <button type="button" data-jump-bottom="true" aria-label="Latest" className="nb-tool-btn mr-auto text-[var(--accent)]" onClick={scroll.follow}>
          <ArrowDown className="size-4" />
          {!deck && "Latest"}
        </button>
      )}
      {context && diffStats && <ReviewChanges diffStats={diffStats} onOpenDiff={composerOn.onOpenDiff} />}
    </div>
    <TimelineMinimap
      items={isQuiet ? readTimeline : timeline}
      activeItemId={findItemId}
      viewportItemId={viewportItemId}
      streaming={turnRunning}
      onJumpTo={jumpToTimelineItem}
    />

    {/* Subtle top scroll fade mask so scrolled text dissolves gracefully under header */}
    {!isEmptyHeroStage && (
      <div
        aria-hidden="true"
        className="nb-timeline-top-fade pointer-events-none absolute inset-x-0 top-0 z-10 h-4"
      />
    )}

    {/* EDGE-TO-EDGE FULL-WIDTH TIMELINE STREAM (zero wasted horizontal margins, clears TimelineMinimap via nb-stage-has-minimap!) */}
    <div
      ref={scroll.attach}
      data-timeline-scroll="true"
      role="region"
      aria-label="Conversation"
      tabIndex={0}
      style={{ scrollbarGutter: "stable", overflowAnchor: "none", paddingBottom: isEmptyHeroStage || phone ? undefined : "calc(var(--dock-height, 220px) - 24px)" }}
      onScroll={scroll.onScroll}
      onClickCapture={scroll.onClickCapture}
      className={`flex-1 overflow-y-auto px-3.5 pt-5 sm:px-5 ${
                    isEmptyHeroStage
                      ? "flex flex-col justify-center pb-8"
                      : // Room for the panel of a leader, which is wider than what index.css leaves free.
                        "nb-stage-has-minimap [.nb-stage-cq:has([data-led-panel=beside])_&]:pr-[388px]!"
                  }`}
    >
      <div data-timeline-width="edge-to-edge" className="w-full space-y-5">
        {timeline.length === 0 && !activeStreaming && (
          <ProjectHomeStage
            projectTitle={projectName(activeState.project.title)}
            workspaceRoot={activeState.project.id === NO_PROJECT ? undefined : activeState.project.workspace_root}
            threadTitle={activeThread?.title}
            isMasterView={isMasterView}
            masterEnabled={activeState.project.master_enabled}
            branch={activeState.radar.git.is_git_repo ? activeState.radar.git.branch : undefined}
            dirtyCount={diffStats?.filesChanged ?? 0}
            composerSlot={isEmptyHeroStage ? renderComposer(true) : undefined}
            onEnableMaster={() => void handleToggleMaster(activeState.project.id, true)}
            onSweep={() => void handleSweep()}
            onOpenDiff={() => {
              setPanelTab("workspace");
              setWsSubTab("diff");
              setPanelOpen(true);
            }}
            onOpenConnectors={() => openSettingsTab("connectors")}
          />
        )}

        {(() => {
          const hiddenInMemory = Math.max(0, readTimeline.length - visibleTimelineCount);
          const hasMoreRemote = threadState !== null && hasOlderMessages(threadState);
          const rows = rowsOf(hiddenInMemory > 0 ? readTimeline.slice(hiddenInMemory) : readTimeline, findOpen ? findItemId : null);
          return (
            <>
              {(hiddenInMemory > 0 || hasMoreRemote) && (
                <div className="flex justify-center pb-1">
                  <button
                    type="button"
                    data-load-earlier="true"
                    disabled={loadingOlderMessages}
                    onClick={() => void handleLoadEarlier()}
                    className="nb-glass-chip inline-flex items-center gap-1.5 rounded-full px-3.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
                  >
                    {loadingOlderMessages ? "Loading earlier messages…" : "Show earlier messages"}
                  </button>
                </div>
              )}
              {rows.map(({ item, thoughts, goesOn }, i) => {
                const isActiveMatch = findOpen && item.id === findItemId;
                return (
                  <div
                    key={item.id}
                    data-timeline-item-id={item.id}
                    className={isActiveMatch ? "nb-find-active" : undefined}
                  >
                    <ErrorBoundary scope="row" label="This message" resetKey={item.content}>
                    {feed === "compact" && isTold(item) && (
                      <div data-told-by={item.thread_id ?? ""} className="mb-1 text-[11px] font-medium text-[var(--fg-subtle)]">{chatName} › you</div>
                    )}
                    {loopReplyRef && item.role === "assistant" && readTurnMeta(item.metadata_json).kind === "loop_update" ? (
                      <button type="button" data-loop-event title="Show tasks"
                        className="flex w-full items-start gap-2 rounded-lg px-2 py-2 text-left text-xs leading-relaxed text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"
                        onClick={() => window.dispatchEvent(new Event("nb-expand-loop"))}>
                        <Repeat2 size={14} className="mt-0.5 shrink-0 text-[var(--accent)]" />
                        <span className="min-w-0 flex-1 whitespace-pre-line [overflow-wrap:anywhere]">
                          {item.content.replace(/^\*\*Project loop\*\* · /, "").replaceAll("\n\n", "\n")}
                        </span>
                        <time dateTime={item.created_at} className="text-[11px] tabular-nums">{formatMoment(item.created_at)}</time>
                      </button>
                    ) : feed === "compact" && isNews(item) ? <FlowLines content={item.content} leader={chatName} led={led} onOpen={openById} /> : <TimelineRow
                      item={item}
                      lazy={i < rows.length - 80}
                      latest={i === rows.length - 1}
                      recent={i >= rows.length - 2}
                      isActiveFindMatch={isActiveMatch}
                      find={isActiveMatch ? findWords : undefined}
                      quiet={isQuiet}
                      thoughts={thoughts}
                      lane={taskAnswered.get(item.id)}
                      onAnswerAgent={item.role === "receipt" ? rowOn.onAnswerAgent : undefined}
                      goesOn={goesOn}
                      onInspectLane={rowOn.onInspectLane}
                      onReusePrompt={rowOn.onReusePrompt}
                      onForkHere={rowOn.onForkHere}
                      onEditHere={item.role === "user" ? rowOn.onEditHere : undefined}
                      onRegenerate={item.role === "assistant" ? rowOn.onRegenerate : undefined}
                      onOtherModel={item.role === "assistant" ? rowOn.onOtherModel : undefined}
                      onFixTurn={rowOn.onFixTurn}
                      waiting={i === rows.length - 1 ? waiting : undefined}
                      onNotify={rowOn.onNotify}
                    />}
                    </ErrorBoundary>
                  </div>
                );
              })}
            </>
          );
        })()}

        {between && <BetweenReplies what={between} />}

        {activeThread && threadState?.arena_id && !activeArenaId && (
          <div className="flex items-center justify-between gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/80 px-3.5 py-2 text-xs">
            <span className="text-[var(--fg-muted)]">Several models worked on this job.</span>
            <button
              type="button"
              data-open-arena="true"
              onClick={() => setActiveArenaId(threadState.arena_id ?? null)}
              className="rounded-lg bg-[var(--accent)] px-3 py-1 font-medium text-[var(--accent-fg)] transition hover:brightness-110"
            >
              Compare results
            </button>
          </div>
        )}

        {activeThread && plan && (
          <PlanCard
            key={plan.id}
            plan={plan}
            busy={planBusy || turnRunning}
            onUpdate={handleUpdatePlan}
            onApprove={handleApprovePlan}
            onRevise={handleRevisePlan}
            onStepStatusChange={handlePlanStepStatus}
          />
        )}

        {activeStreaming && (
          <WorkActivityRail turn={activeStreaming} quiet={isQuiet} />
        )}

        {activeLanes.length > 0 && (
          <div data-inline-agents="true" className="-mx-2 pt-1">
            {activeLanes.map((lane) => (
              <CrewAtWork
                key={lane.id}
                lane={lane}
                approvals={pendingApprovals.filter((a) => a.lane_id === lane.id)}
                onOpen={handleSelectLane}
                onDecide={(id, approved) => void handleDecideApproval(id, approved)}
                onNotify={(message) => notify(message, { tone: "danger" })}
              />
            ))}
          </div>
        )}

        {!pinned && approvalCards}

        {unread.map((item) => (
          <TimelineRow key={item.id} item={item} unread onTakeBack={rowOn.onTakeBack} />
        ))}
        {!turnRunning && (
          <BackgroundWork tasks={threadState?.background ?? NONE} onStop={() => void handleStopBackground(activeThread!.id)} />
        )}
        <QueuedMessages
          queued={queuedThoughts}
          streaming={turnRunning}
          stopped={Boolean(activeThread?.stopped_by_person)}
          onSendNow={() => void handleSendQueuedNow()}
          onEdit={(message) => void handleEditQueued(message)}
          onRemove={(message) => void handleDeleteThought(message.id)}
          onRunInSubagent={(message) => void handleDispatchQueuedThought(message)}
        />
        <UnsentMessages
          messages={unsentHere}
          onTry={offline ? undefined : () => outboxRef.current?.now(unsentHere[0].threadId)}
          onEdit={(message) => void handleEditUnsent(message)}
          onRemove={takeOutUnsent}
        />
      </div>
    </div>

    {pinned && approvalCards}

    {/* ALWAYS-LIVE ISOLATED COMPOSER DOCK (centered on empty hero stage; edge-to-edge on active chats!) */}
    {!isEmptyHeroStage && (
      <div ref={scroll.attachDock} className="contents">
        {renderComposer(false)}
      </div>
    )}
  </AnswerDraft.Provider>
  </WorkspaceRoot.Provider>
  );
}
