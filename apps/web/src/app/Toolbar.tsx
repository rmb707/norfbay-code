import { StopReading } from "../components/VoiceReadbackButton";
import type { ReactNode } from "react";
import { usePhone } from "../hooks/usePhone";
import { MenuDivider, MenuItem } from "../components/RowMenu";
import { openLoops } from "../openLoops";
import { Infinity as LoopIcon, Compass, GitBranch, KeyRound, Lock, PanelLeft, PanelRight, ShieldAlert, Users } from "lucide-react";
import { api, errorText } from "../api";
import { KEYS } from "../shortcuts";
import { LiveActivityPill } from "../components/LiveActivityPill";
import { ProjectIcon } from "../components/ProjectIcon";
import { ThreadHostChip, type ThreadHostChoice } from "../components/ThreadHost";
import { TitleMenu } from "../components/TitleMenu";
import { PullRequestChip } from "../pulls/PullRequestChip";
import { Tooltip } from "../components/Tooltip";
import { projectName } from "../modelLabels";
import { NO_PROJECT } from "../noProject";
import { TurnStatus } from "../components/TurnStatus";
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
import type { useLiveWork } from "./useLiveWork";
import type { useNavigation } from "./useNavigation";
import type { useNewThread } from "./useNewThread";
import type { useSideViews } from "./useSideViews";
import type { useProjectActions } from "./useProjectActions";
import type { useThreadList } from "./useThreadList";
import type { useViewData } from "./useViewData";

/** The title bar: where one is, and what needs the person or is under way. */
export function Toolbar({
  notify, setActiveSignIn, setActiveSecretPrompt, setIconPickerProject, openSettingsTab, setRewindTarget, setGlobalSearch,
  turnIntoProject, selectedProjectId, sys, tree, profiles, defaultThreadHost, clusterDevices, threadState, boardExpanded,
  setBoardExpanded, setPanelOpen, panelOpen, setPanelTab, setWsSubTab, compact, alone, navOpen, navIsDrawer, sidebarInline,
  tightHeader, toggleSidebar, panelView, activeState, activeThread, threadPulls, isMasterView, activeStreaming, turnRunning,
  setFindOpen, leader, leaderName, handleCreateCheckpoint, running, hasAnyLiveWork, waitingPages, handleSelectLane, openThread,
  splitWithLastThread, openById, handleChangeThreadHost, handleSetDefaultThreadHost, teamState, openInBrowser, showPullRequest,
  openTeamInspector, handleMakeMaster, organizing, editingHeaderTitle, setEditingHeaderTitle, headerTitleDraft,
  setHeaderTitleDraft, headerRenameRef, startRename, handleRenameThread, handleSettleThread, pendingApprovals, activeLanes,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "setActiveSignIn" | "setActiveSecretPrompt" | "setIconPickerProject" | "openSettingsTab" | "setRewindTarget"
    | "setGlobalSearch" | "turnIntoProject"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "sys" | "tree" | "profiles" | "defaultThreadHost" | "clusterDevices" | "threadState"
  > &
  Pick<
    ReturnType<typeof useLayout>,
    "boardExpanded" | "setBoardExpanded" | "setPanelOpen" | "panelOpen" | "setPanelTab" | "setWsSubTab" | "compact"
    | "alone"
  > &
  Pick<
    ReturnType<typeof useSidePanel>,
    "navOpen" | "navIsDrawer" | "sidebarInline" | "tightHeader" | "toggleSidebar" | "panelView"
  > &
  Pick<ReturnType<typeof useShownThread>, "activeState" | "activeThread" | "threadPulls"> &
  Pick<ReturnType<typeof useTimeline>, "isMasterView" | "activeStreaming" | "turnRunning" | "setFindOpen"> &
  Pick<ReturnType<typeof useRoute>, "leader" | "leaderName"> &
  Pick<ReturnType<typeof useThreadActions>, "handleCreateCheckpoint"> &
  Pick<ReturnType<typeof useLiveWork>, "running" | "hasAnyLiveWork" | "waitingPages"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane" | "openThread" | "splitWithLastThread" | "openById"> &
  Pick<ReturnType<typeof useNewThread>, "handleChangeThreadHost" | "handleSetDefaultThreadHost"> &
  Pick<ReturnType<typeof useSideViews>, "teamState" | "openInBrowser" | "showPullRequest" | "openTeamInspector"> &
  Pick<ReturnType<typeof useProjectActions>, "handleMakeMaster"> &
  Pick<
    ReturnType<typeof useThreadList>,
    "organizing" | "editingHeaderTitle" | "setEditingHeaderTitle" | "headerTitleDraft" | "setHeaderTitleDraft"
    | "headerRenameRef" | "startRename" | "handleRenameThread" | "handleSettleThread"
  > &
  Pick<ReturnType<typeof useViewData>, "pendingApprovals" | "activeLanes">) {
  const phone = usePhone() && !!activeThread && !!activeState && !editingHeaderTitle;
  const approvals = phone ? pendingApprovals.filter(a => a.lane_id || a.project_id !== activeState.project.id ||
    (a.thread_id && a.thread_id !== activeThread.id)) : pendingApprovals;
  const reviewApprovals = () => {
    const first = approvals[0];
    const lane = first?.lane_id && activeState?.lanes.find(l => l.id === first.lane_id);
    if (lane) return handleSelectLane(lane);
    setPanelTab("workspace");
    setWsSubTab("radar");
    setPanelOpen(true);
  };
  const activity = (
    <LiveActivityPill
      running={running}
      inline={phone}
      dotOnly={tightHeader}
      hasHintActive={hasAnyLiveWork}
      onJumpToThread={(_pid, tid) => {
        if (phone) window.dispatchEvent(new Event("nb-close-popovers"));
        openById(tid);
      }}
      onJumpToLane={async (pid, lid) => {
        if (phone) window.dispatchEvent(new Event("nb-close-popovers"));
        try {
          handleSelectLane((await api.laneTimeline(pid, lid)).lane);
        } catch (e) {
          notify(`Could not open the agent: ${errorText(e)}`, { tone: "danger" });
        }
      }}
      onOpenBrowser={() => {
        if (phone) window.dispatchEvent(new Event("nb-close-popovers"));
        setPanelTab("browser");
        setPanelOpen(true);
      }}
      onNotify={notify}
    />
  );
  const needsOwner =
    approvals.length > 0 || waitingPages.length > 0 || Boolean(sys?.pending_secret_prompts?.length);
  const threadHost: ThreadHostChoice | undefined = activeThread && !isMasterView && clusterDevices.length > 1
    ? {
        machines: clusterDevices,
        current: activeThread.target_host || "mac",
        usual: defaultThreadHost,
        onChoose: (host) => void handleChangeThreadHost(activeThread.id, host),
        onMakeUsual: (host) => void handleSetDefaultThreadHost(host),
        onManage: () => openSettingsTab("tailscale"),
      }
    : undefined;
  const projectMaster = tree.find((n) => n.project.id === activeThread?.project_id)?.threads.find((tn) => tn.thread.kind === "master")?.thread;
  const titleMenu = (title: string, icon?: ReactNode) => (
    <TitleMenu
      key={activeThread?.id ?? selectedProjectId}
      title={title}
      phone={phone ? {
        project: projectName(activeState.project.title),
        status: activeStreaming && turnRunning ? <TurnStatus turn={activeStreaming} dotOnly={false} /> : null,
        attention: needsOwner || !!teamState?.active_collisions?.length,
        actions: (
          <>
            <MenuItem icon={PanelRight} data-topbar-sidepanel-btn="true" onSelect={() => setPanelOpen(!panelOpen)}>
              {panelOpen ? "Close side panel" : "Open side panel"}
            </MenuItem>
            {approvals.length > 0 && <MenuItem icon={ShieldAlert} count={approvals.length} onSelect={reviewApprovals}>Waiting for approval</MenuItem>}
            {waitingPages.length > 0 && (
              <MenuItem icon={KeyRound} data-topbar-sign-in-pill="true" onSelect={() => setActiveSignIn(waitingPages[0].session_id)}>Sign in</MenuItem>
            )}
            {sys?.pending_secret_prompts?.[0] && (
              <MenuItem icon={Lock} data-topbar-secret-pill="true" onSelect={() => setActiveSecretPrompt(sys.pending_secret_prompts![0])}>
                Enter {sys.pending_secret_prompts[0].label || sys.pending_secret_prompts[0].service}
              </MenuItem>
            )}
            {activity}
            {leader && <MenuItem icon={Compass} data-open-leader={leader.id} onSelect={() => openById(leader.id)}>Back to {leaderName}</MenuItem>}
            {activeThread.project_id !== NO_PROJECT && <MenuItem icon={LoopIcon} data-lead-loops="true" onSelect={() => openLoops(activeThread.project_id)}>Loops</MenuItem>}
            {threadPulls[0] && <MenuItem icon={GitBranch} onSelect={() => showPullRequest(null)}>Pull request</MenuItem>}
            <MenuItem icon={Users} count={teamState?.active_collisions?.length} onSelect={openTeamInspector}>Team</MenuItem>
            <MenuDivider />
          </>
        ),
      } : undefined}
      icon={icon}
      projectId={activeState!.project.id}
      worktreePath={activeThread?.worktree_path}
      thread={
        activeThread && !isMasterView
          ? {
              id: activeThread.id,
              settled: activeThread.status === "completed",
              onRename: startRename,
              onSettle: () => void handleSettleThread(activeThread.id, activeThread.status !== "completed"),
              onSnooze: (anchor) => organizing.openSnooze([activeThread.id], anchor),
              onMove: (anchor) => organizing.openMove([activeThread.id], anchor),
              onTurnIntoProject: activeThread.project_id === NO_PROJECT ? () => turnIntoProject(activeThread) : undefined,
            }
          : undefined
      }
      master={
        activeThread && !isMasterView && activeThread.project_id !== NO_PROJECT
          ? {
              open: projectMaster && (() => openThread(projectMaster)),
              make: () => void handleMakeMaster(activeThread.project_id, activeThread),
            }
          : undefined
      }
      board={isMasterView ? { open: boardExpanded, onToggle: () => setBoardExpanded((v) => !v) } : undefined}
      checkpoints={
        activeThread && activeState!.radar.git.is_git_repo
          ? {
              list: threadState?.checkpoints ?? NONE,
              busy: turnRunning,
              onRewind: setRewindTarget,
              onCreate: handleCreateCheckpoint,
            }
          : undefined
      }
      host={threadHost}
      onSplit={alone || !activeThread ? undefined : splitWithLastThread}
      onFind={activeThread ? () => setFindOpen(true) : undefined}
      onSearchAll={() => setGlobalSearch("")}
      onUsage={activeThread ? () => openSettingsTab("usage", activeThread) : undefined}
      onOpenInBrowser={openInBrowser}
      onNotify={notify}
    />
  );

  if (phone) {
    return (
      <header data-phone-header className="nb-toolbar-glass z-20 flex shrink-0 items-center gap-1 px-2 py-1">
        <button type="button" data-show-sidebar-btn="true" aria-label="Show sidebar" aria-expanded={navOpen}
          className="nb-tool-btn" onClick={toggleSidebar}>
          <PanelLeft className="size-[18px]" />
        </button>
        {titleMenu(isMasterView ? "Master" : activeThread.title)}
        <StopReading />
      </header>
    );
  }

  return (
    <header className="nb-toolbar-glass nb-header-cq nb-app-header z-20 has-[[aria-expanded=true]]:z-40 flex h-12 shrink-0 items-center justify-between gap-3 px-3 sm:px-4">
      <div className="flex min-w-0 flex-1 items-center gap-2 overflow-x-clip has-[[aria-expanded=true]]:overflow-visible">
        {!sidebarInline && (
          <Tooltip label="Show sidebar" shortcut={KEYS.sidebar} side="bottom">
            <button
              type="button"
              data-show-sidebar-btn="true"
              aria-expanded={navIsDrawer ? navOpen : undefined}
              onClick={toggleSidebar}
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95"
              aria-label="Show sidebar"
            >
              <PanelLeft className="h-4 w-4" />
            </button>
          </Tooltip>
        )}

        {activeState && (() => {
          const projProfile = profiles.find((pr) => pr.id === activeState.project.profile_id);
          return (
          <div className="flex min-w-0 items-center gap-1.5 text-[13px]">
            {!(compact && activeThread) && (
              <>
                <Tooltip label="Change project icon" hint="Assign an image or app icon" side="bottom">
                  <button
                    type="button"
                    aria-label="Change project icon"
                    data-header-project-icon="true"
                    onClick={() => setIconPickerProject(activeState.project)}
                    className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md transition hover:bg-[var(--surface-hover)] active:scale-95"
                  >
                    <ProjectIcon
                      iconPath={activeState.project.icon_path}
                      title={activeState.project.title}
                      color={projProfile?.color}
                      size={18}
                    />
                  </button>
                </Tooltip>
                {activeThread ? (
                  <span className="max-w-[160px] shrink-0 truncate font-semibold tracking-[-0.01em] text-[var(--fg)] lg:max-w-[200px]">
                    {projectName(activeState.project.title)}
                  </span>
                ) : (
                  titleMenu(projectName(activeState.project.title))
                )}
              </>
            )}

            {activeThread && (
              <>
                {!compact && <span aria-hidden className="shrink-0 text-[var(--fg-subtle)]/50">/</span>}
                {leader && (
                  <Tooltip label={`Back to “${leaderName}”`} hint="The thread that leads this one" side="bottom">
                    <button
                      type="button"
                      data-open-leader={leader.id}
                      aria-label={`Back to “${leaderName}”`}
                      onClick={() => openById(leader.id)}
                      className="inline-flex max-w-[180px] shrink-0 items-center gap-1 rounded-md px-1 py-0.5 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
                    >
                      <Compass className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
                      {!compact && <span className="truncate">{leaderName}</span>}
                    </button>
                  </Tooltip>
                )}
                {leader && <span aria-hidden className="shrink-0 text-[var(--fg-subtle)]/50">/</span>}
                {isMasterView ? (
                  titleMenu("Master", <Compass className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />)
                ) : editingHeaderTitle ? (
                  <input
                    ref={headerRenameRef}
                    data-header-rename-input="true"
                    aria-label="Rename active thread"
                    value={headerTitleDraft}
                    onChange={(e) => setHeaderTitleDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        setEditingHeaderTitle(false);
                        void handleRenameThread(activeThread.id, headerTitleDraft);
                      } else if (e.key === "Escape") {
                        e.preventDefault();
                        setEditingHeaderTitle(false);
                      }
                    }}
                    onBlur={() => {
                      setEditingHeaderTitle(false);
                      void handleRenameThread(activeThread.id, headerTitleDraft);
                    }}
                    className="w-48 max-w-[260px] rounded-md border border-[var(--accent)]/60 bg-[var(--surface)] px-2 py-0.5 text-[13px] font-medium text-[var(--fg)] focus:outline-none"
                  />
                ) : (
                  titleMenu(activeThread.title)
                )}
                {(isMasterView || activeThread.mode === "lead" || (!activeThread.led_by && activeThread.id.startsWith("t3_"))) && activeThread.project_id !== NO_PROJECT && (
                  <Tooltip label="Project loops" hint="Open the board for this lead" side="bottom">
                    <button type="button" data-lead-loops aria-label="Project loops" onClick={() => openLoops(activeThread.project_id)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-lg px-1.5 py-1 text-[12px] text-[var(--accent)] hover:bg-[var(--surface-hover)]">
                      <LoopIcon className="size-4" />{!tightHeader && "Loops"}
                    </button>
                  </Tooltip>
                )}
                {activeStreaming && turnRunning && <TurnStatus turn={activeStreaming} dotOnly={tightHeader} />}
                {threadPulls[0] && (
                  <PullRequestChip
                    pull={threadPulls[0]}
                    small={tightHeader}
                    open={panelOpen && panelView === "pull_request"}
                    onOpen={() => (panelOpen && panelView === "pull_request" ? setPanelOpen(false) : showPullRequest(null))}
                  />
                )}
              </>
            )}

            {activeState.radar.git.is_git_repo && (
              <span className="nb-h-hide-960 hidden min-w-0 max-w-[140px] items-center gap-1 pl-1 text-[11px] text-[var(--fg-subtle)] md:inline-flex">
                <GitBranch className="h-2.5 w-2.5 shrink-0 opacity-70" />
                <span className="truncate">{activeState.radar.git.branch}</span>
              </span>
            )}

            {threadHost && threadHost.current !== "mac" && <ThreadHostChip {...threadHost} />}

            {(() => {
              const remotePeerCount = (teamState?.presence ?? []).filter((p) => !p.is_local).length;
              const remoteLeaseCount = (teamState?.leases ?? []).filter((l) => !l.is_local).length;
              const collisionCount = (teamState?.active_collisions ?? []).length;
              const unackedCount = teamState?.unacked_handoffs ?? 0;
              const hasAlert = collisionCount > 0;
              const hasActivity = remotePeerCount > 0 || remoteLeaseCount > 0 || unackedCount > 0;
              // Whisper-quiet topbar: surface Team pill only when teammates or collisions are live (otherwise reachable via Side Panel)
              if (!hasAlert && !hasActivity) return null;
              return (
                <Tooltip
                  label={
                    hasAlert
                      ? `A teammate is editing the same file${collisionCount > 1 ? "s" : ""} (${collisionCount})`
                      : `Team: ${remotePeerCount} online, ${remoteLeaseCount} file${remoteLeaseCount === 1 ? "" : "s"} in use`
                  }
                  hint="See what teammates are working on"
                  tone={hasAlert ? "warning" : "accent"}
                  side="bottom"
                >
                  <button
                    type="button"
                    data-topbar-team-pill="true"
                    onClick={openTeamInspector}
                    className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-full border px-2 py-0.5 tabular-nums text-[10px] transition active:scale-95 ${
                          hasAlert
                            ? "border-[var(--warning)]/50 bg-[var(--warning)]/15 text-[var(--warning)]"
                            : "hidden border-[var(--accent)]/35 bg-[var(--accent-soft)] text-[var(--accent)] md:inline-flex"
                        }`}
                  >
                    <Users className="h-2.5 w-2.5 shrink-0" />
                    <span className="nb-h-hide-780">
                      {hasAlert ? `${collisionCount} overlap` : `Team · ${remotePeerCount}`}
                    </span>
                    {hasAlert && <span className="hidden">{collisionCount}</span>}
                    {unackedCount > 0 && (
                      <span className="rounded-full bg-[var(--accent)] px-1 text-[10px] font-semibold text-[var(--accent-fg)]">
                        {unackedCount}
                      </span>
                    )}
                  </button>
                </Tooltip>
              );
            })()}
          </div>
          );
        })()}
      </div>

      {/* Only the side panel button lives here. The rest comes and goes with something that needs the owner or is under way. */}
      {activeState && (
        <div className="flex shrink-0 items-center gap-1">
          {/* An open sidebar shows this already. A phone has no room for all of them, and what needs the owner goes first. */}
          {!sidebarInline && !(compact && needsOwner) && activity}

          {pendingApprovals.length > 0 && (
            <button
              onClick={reviewApprovals}
              className="nb-tool-btn bg-[var(--warning)]/15 text-[var(--warning)]"
              title="Review what waits for your approval"
              aria-label={`${pendingApprovals.length} waiting for your approval`}
            >
              <ShieldAlert className="h-3.5 w-3.5" />
              {pendingApprovals.length}
            </button>
          )}

          {waitingPages.length > 0 && (
            <Tooltip label="A page needs you to sign in" hint={waitingPages[0].url} tone="accent" side="bottom">
              <button
                type="button"
                data-topbar-sign-in-pill="true"
                onClick={() => setActiveSignIn(waitingPages[0].session_id)}
                className="nb-tool-btn max-w-[155px] bg-[var(--accent-soft)] text-[var(--accent)]"
              >
                <KeyRound className="h-3.5 w-3.5 shrink-0" />
                <span className="nb-h-hide-960 truncate">
                  Sign in · {waitingPages[0].ask?.site || waitingPages[0].gate.domain}
                </span>
              </button>
            </Tooltip>
          )}

          {(sys?.pending_secret_prompts?.length ?? 0) > 0 && (
            <Tooltip
              label={sys!.pending_secret_prompts!.length > 1 ? "Agents need keys from you" : "An agent needs a key from you"}
              tone="accent"
              side="bottom"
            >
              <button
                type="button"
                data-topbar-secret-pill="true"
                aria-label={`Enter ${sys!.pending_secret_prompts![0].label || sys!.pending_secret_prompts![0].service}`}
                onClick={() => setActiveSecretPrompt(sys!.pending_secret_prompts![0])}
                className="nb-tool-btn max-w-[165px] bg-[var(--warning)]/15 text-[var(--warning)]"
              >
                <Lock className="h-3.5 w-3.5 shrink-0" />
                <span className="nb-h-hide-960 truncate">
                  Key · {sys!.pending_secret_prompts![0].label || sys!.pending_secret_prompts![0].service}
                </span>
                {sys!.pending_secret_prompts!.length > 1 && (
                  <span className="shrink-0 rounded-full bg-[var(--warning)]/20 px-1 tabular-nums text-[10px]">
                    {sys!.pending_secret_prompts!.length}
                  </span>
                )}
              </button>
            </Tooltip>
          )}

          <Tooltip label="Side panel" hint="Changes ⌘D, browser ⌘B, terminal ⌘J" side="bottom">
            <button
              type="button"
              data-topbar-sidepanel-btn="true"
              onClick={() => {
                window.dispatchEvent(new CustomEvent("nb-close-popovers"));
                setPanelOpen((v) => !v);
              }}
              aria-label="Toggle side panel"
              aria-pressed={panelOpen}
              className="nb-tool-btn"
            >
              <PanelRight className="h-4 w-4" />
              {activeLanes.length > 0 && (
                <span className="rounded-full bg-[var(--accent)] px-1.5 tabular-nums text-[10px] font-semibold text-[var(--accent-fg)]">
                  {activeLanes.length}
                </span>
              )}
              {activeLanes.length === 0 && (sys?.active_browser_sessions ?? 0) > 0 && (
                <span className="h-1.5 w-1.5 rounded-full bg-[var(--accent)]" aria-hidden="true" />
              )}
            </button>
          </Tooltip>
        </div>
      )}
    </header>
  );
}
