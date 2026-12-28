import { Suspense } from "react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { SidePanelHeader } from "../components/SidePanelHeader";
import { ResizeHandle } from "../components/ResizeHandle";
import { OpenLine } from "../components/openLine";
import { SubagentList, SubagentPanel } from "../components/SubagentPanel";
import { openPullRequest } from "../pulls/pulls";
import { PANEL_MIN } from "../hooks/useColumns";
import {
  PANEL_LOADING,
  ControlPane,
  DiffInspector,
  FilesPanel,
  PullRequestPanel,
  TeamPanel,
  TerminalPane,
} from "./panels";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useNoteSearch } from "./useNoteSearch";
import type { useTerminalCommands } from "./useTerminalCommands";
import type { useRefresh } from "./useRefresh";
import type { useLiveWork } from "./useLiveWork";
import type { useNavigation } from "./useNavigation";
import type { useSideViews } from "./useSideViews";
import type { useProjectWork } from "./useProjectWork";
import type { useViewData } from "./useViewData";
import type { useQuestions } from "./useQuestions";
import { InsightsView } from "./InsightsView";
import { SystemView } from "./SystemView";

/** The side panel: browser, helpers, terminal and workspace. */
export function SidePanel({
  notify, setActiveSignIn, openSettingsTab, setBrowserInitialUrl, browserInitialUrl, browserSession, setBrowserSession,
  browserTask, setBrowserTask, setShowCrew, selectedLaneId, setSelectedLaneId, sys, activeLaneData, setPanelOpen, panelTab,
  wsSubTab, panelBeside, panelWidth, panelMax, setPanelWidth, terminalMounted, insertIntoComposer, composerKey, panelDrawerRef,
  openPanel, panelView, showPanelView, activeState, activeThread, threadPulls, shownPull, filePlace, openLine, turnRunning,
  repowiseReindexing, setRepowiseReindexing, recallLoading, setRecallLoading, setRecallError, recallError, rwLoading,
  setRwLoading, setRwError, rwError, setCardDraft, cardDraft, savingCard, recallQ, setRecallQ, setRecallOut, recallOut, rwQ,
  setRwQ, setRwOut, rwOut, terminalCommands, refreshShown, refreshNow, refreshLane, waitingPages, handleSelectLane, openThread,
  teamState, showPullRequest, refreshTeamState, syncingDrive, handleSyncDrive, handleSaveCard, handleDecideApproval,
  handleDismissFinding, handleDispatchFinding, cardText, openFindings, pendingApprovals, activeLanes, finishedLanes,
  laneApprovals, lastReply,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "setActiveSignIn" | "openSettingsTab" | "setBrowserInitialUrl" | "browserInitialUrl" | "browserSession"
    | "setBrowserSession" | "browserTask" | "setBrowserTask" | "setShowCrew"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedLaneId" | "setSelectedLaneId"> &
  Pick<ReturnType<typeof useWorkspaceData>, "sys" | "activeLaneData"> &
  Pick<
    ReturnType<typeof useLayout>,
    "setPanelOpen" | "panelTab" | "wsSubTab" | "panelBeside" | "panelWidth" | "panelMax" | "setPanelWidth"
  > &
  Pick<
    ReturnType<typeof useSidePanel>,
    "terminalMounted" | "insertIntoComposer" | "composerKey" | "panelDrawerRef" | "openPanel" | "panelView"
    | "showPanelView"
  > &
  Pick<ReturnType<typeof useShownThread>, "activeThread" | "threadPulls" | "shownPull" | "filePlace" | "openLine"> &
  Pick<ReturnType<typeof useTimeline>, "turnRunning"> &
  Pick<
    ReturnType<typeof useNoteSearch>,
    "repowiseReindexing" | "setRepowiseReindexing" | "recallLoading" | "setRecallLoading" | "setRecallError"
    | "recallError" | "rwLoading" | "setRwLoading" | "setRwError" | "rwError" | "setCardDraft" | "cardDraft"
    | "savingCard" | "recallQ" | "setRecallQ" | "setRecallOut" | "recallOut" | "rwQ" | "setRwQ" | "setRwOut" | "rwOut"
  > &
  Pick<ReturnType<typeof useTerminalCommands>, "terminalCommands"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown" | "refreshNow" | "refreshLane"> &
  Pick<ReturnType<typeof useLiveWork>, "waitingPages"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane" | "openThread"> &
  Pick<ReturnType<typeof useSideViews>, "teamState" | "showPullRequest" | "refreshTeamState"> &
  Pick<
    ReturnType<typeof useProjectWork>,
    "syncingDrive" | "handleSyncDrive" | "handleSaveCard" | "handleDecideApproval" | "handleDismissFinding"
    | "handleDispatchFinding"
  > &
  Pick<
    ReturnType<typeof useViewData>,
    "cardText" | "openFindings" | "pendingApprovals" | "activeLanes" | "finishedLanes" | "laneApprovals"
  > &
  Pick<ReturnType<typeof useQuestions>, "lastReply"> &
  {
  activeState: import("../types").ProjectStatePayload;
}) {
  return (
    <>
      {panelBeside ? (
        <ResizeHandle
          label="Resize side panel"
          value={panelWidth}
          min={PANEL_MIN}
          max={panelMax}
          columnAfter
          onChange={setPanelWidth}
          onReset={() => setPanelWidth()}
          onClose={() => setPanelOpen(false)}
        />
      ) : (
        <div className="nb-scrim" data-drawer-scrim="panel" onClick={() => setPanelOpen(false)} />
      )}
      <aside
        ref={panelDrawerRef}
        style={{ width: panelWidth }}
        {...(panelBeside
          ? {}
          : { role: "dialog", "aria-modal": true, "aria-label": "Side panel", tabIndex: -1 })}
        data-drawer={panelBeside ? undefined : "panel"}
        className={`flex min-h-0 shrink-0 flex-col overflow-hidden bg-[var(--sidebar)] ${
                  panelBeside ? "" : "nb-drawer nb-drawer-right border-l border-[var(--border)]"
                }`}
      >
        <ErrorBoundary scope="panel" label="This panel" resetKey={panelView} onDismiss={() => setPanelOpen(false)}>
        <SidePanelHeader
          view={panelView}
          liveSessions={sys?.active_browser_sessions ?? 0}
          counts={{
            team:
              (teamState?.active_collisions?.length ?? 0) ||
              (teamState?.unacked_handoffs ?? 0) ||
              (teamState?.presence ?? []).filter((p) => !p.is_local).length,
            insights: openFindings.length + pendingApprovals.length,
          }}
          hasSystem={Boolean(
            sys && (sys.router_configured || sys.boat_configured || sys.training.upload_enabled || (sys.computer_targets?.length ?? 0) > 1),
          )}
          hasPullRequest={threadPulls.length > 0 || shownPull !== null}
          onSelect={showPanelView}
          onClose={() => setPanelOpen(false)}
        />

        {/* The terminal stays mounted so its shells survive switching views. */}
        {(terminalMounted || panelTab === "terminal") && (
          <div
            className={
              panelTab === "terminal"
                ? "flex min-h-0 flex-1 flex-col overflow-hidden"
                : "hidden"
            }
          >
            <ErrorBoundary scope="panel" label="Terminal" resetKey={activeState.project.id}>
            <Suspense
              fallback={
                <div data-nb-loading="true" className="flex flex-1 items-center justify-center text-xs text-[var(--fg-subtle)]">
                  Starting the terminal…
                </div>
              }
            >
              <TerminalPane
                projectId={activeState.project.id}
                threadId={activeThread?.id}
                workspaceRoot={
                  activeThread?.worktree_path || activeState.project.workspace_root
                }
                commands={terminalCommands}
              />
            </Suspense>
            </ErrorBoundary>
          </div>
        )}

        {panelTab === "agents" && (
          <div data-agents-panel="true" role="region" aria-label="Agents" tabIndex={-1} className="flex min-h-0 flex-1 flex-col focus:outline-none">
            <ErrorBoundary scope="panel" label="Agents" resetKey={selectedLaneId}>
              {activeLaneData ? (
                <SubagentPanel
                  key={activeLaneData.lane.id}
                  data={activeLaneData}
                  approvals={laneApprovals}
                  onSelectLane={handleSelectLane}
                  onRefresh={async () => {
                    await Promise.all([refreshLane(activeState.project.id, activeLaneData.lane.id), refreshNow()]);
                  }}
                  onNotify={notify}
                  onClose={() => setSelectedLaneId(null)}
                />
              ) : (
                <SubagentList lanes={[...activeLanes, ...finishedLanes]} onOpen={handleSelectLane} onStart={() => setShowCrew(true)} />
              )}
            </ErrorBoundary>
          </div>
        )}

        {panelTab === "browser" && (
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
            <ErrorBoundary
              scope="panel"
              label="Browser"
              resetKey={activeState.project.id}
            >
            <Suspense
              fallback={
                <div data-nb-loading="true" className="flex flex-1 items-center justify-center text-xs text-[var(--fg-subtle)]">
                  Loading…
                </div>
              }
            >
              <ControlPane
                projectId={activeState.project.id}
                parentThreadId={activeThread?.id ?? null}
                waiting={waitingPages}
                openUrl={browserInitialUrl}
                onUrlOpened={() => setBrowserInitialUrl(null)}
                showSession={browserSession}
                onSessionShown={() => setBrowserSession(null)}
                task={browserTask}
                onTaskStarted={() => setBrowserTask(null)}
                draft={composerKey() ?? ""}
                onAdded={() => {
                  if (!panelBeside) setPanelOpen(false);
                }}
                root={filePlace?.root ?? ""}
                onAgentSpawned={() => void refreshNow()}
                onOpenSignIn={setActiveSignIn}
                onNotify={notify}
              />
            </Suspense>
            </ErrorBoundary>
          </div>
        )}

        {panelTab === "workspace" && wsSubTab === "files" && filePlace && (
          <div className="min-h-0 flex-1">
            <ErrorBoundary scope="panel" label="Files" resetKey={activeState.project.id}>
              <Suspense fallback={PANEL_LOADING}>
                <FilesPanel {...filePlace} draft={composerKey() ?? ""} onNotify={notify} />
              </Suspense>
            </ErrorBoundary>
          </div>
        )}

        {panelTab === "workspace" && wsSubTab === "diff" && filePlace && (
          <div className="min-h-0 flex-1">
            <ErrorBoundary scope="panel" label="Changes" resetKey={`${activeState.project.id}:${activeThread?.id ?? ""}`}>
              <Suspense fallback={PANEL_LOADING}>
                <OpenLine.Provider value={openLine}>
                  <DiffInspector
                    projectId={activeState.project.id}
                    threadId={activeThread?.id ?? null}
                    workspaceRoot={filePlace.root}
                    branchFallback={
                      activeThread?.branch || (activeState.radar.git.is_git_repo ? activeState.radar.git.branch : undefined)
                    }
                    draft={composerKey() ?? ""}
                    onGitMutated={() => void refreshNow()}
                  />
                </OpenLine.Provider>
              </Suspense>
            </ErrorBoundary>
          </div>
        )}

        {panelTab === "workspace" && wsSubTab !== "files" && wsSubTab !== "diff" && (
          <div className="flex-1 space-y-3 overflow-y-auto p-3 text-xs">
            {panelTab === "workspace" && (
              <>
                {wsSubTab === "team" && (
                  <ErrorBoundary scope="panel" label="Team" resetKey={activeState.project.id}>
                  <Suspense
                    fallback={
                      <div className="rounded-xl border border-[var(--border)] bg-[var(--surface)] p-4 text-[11px] text-[var(--fg-muted)]">
                        Loading team…
                      </div>
                    }
                  >
                    <TeamPanel
                      projectId={activeState.project.id}
                      teamState={teamState}
                      onRefresh={() => refreshTeamState(activeState.project.id)}
                      onPullIntoComposer={(text) => insertIntoComposer(text)}
                      onOpenTeamSettings={() => openSettingsTab("tailscale")}
                      onNotify={notify}
                    />
                  </Suspense>
                  </ErrorBoundary>
                )}

                {wsSubTab === "harness" && (
                  <SystemView
                    notify={notify} openSettingsTab={openSettingsTab} sys={sys} activeState={activeState}
                    syncingDrive={syncingDrive} handleSyncDrive={handleSyncDrive}
                  />
                )}

                {wsSubTab === "pull" && (
                  <ErrorBoundary scope="panel" label="Pull request" resetKey={`${activeThread?.id ?? ""}:${shownPull ?? ""}`}>
                  <Suspense fallback={PANEL_LOADING}>
                    <PullRequestPanel
                      url={shownPull}
                      pulls={threadPulls}
                      projectId={activeState.project.id}
                      threadId={activeThread?.id ?? null}
                      working={turnRunning}
                      onShow={(url) => showPullRequest(url)}
                      onFind={() => openPullRequest({ projectId: activeState.project.id })}
                      onOpenThread={openThread}
                      onSendToChat={(text) => insertIntoComposer(text)}
                    />
                  </Suspense>
                  </ErrorBoundary>
                )}

                <InsightsView
                  notify={notify} sys={sys} wsSubTab={wsSubTab} openPanel={openPanel} activeState={activeState}
                  filePlace={filePlace} repowiseReindexing={repowiseReindexing} setRepowiseReindexing={setRepowiseReindexing}
                  recallLoading={recallLoading} setRecallLoading={setRecallLoading} setRecallError={setRecallError}
                  recallError={recallError} rwLoading={rwLoading} setRwLoading={setRwLoading} setRwError={setRwError}
                  rwError={rwError} setCardDraft={setCardDraft} cardDraft={cardDraft} savingCard={savingCard} recallQ={recallQ}
                  setRecallQ={setRecallQ} setRecallOut={setRecallOut} recallOut={recallOut} rwQ={rwQ} setRwQ={setRwQ}
                  setRwOut={setRwOut} rwOut={rwOut} refreshShown={refreshShown} handleSaveCard={handleSaveCard}
                  handleDecideApproval={handleDecideApproval} handleDismissFinding={handleDismissFinding}
                  handleDispatchFinding={handleDispatchFinding} cardText={cardText} openFindings={openFindings}
                  pendingApprovals={pendingApprovals} lastReply={lastReply}
                />
            </>
          )}
        </div>
      )}
        </ErrorBoundary>
    </aside>
    </>
  );
}
