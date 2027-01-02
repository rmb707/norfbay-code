import { lazy, Suspense, useEffect, useState } from "react";
import { useLoopNavigation } from "./openLoops";
import type { BotsTarget } from "./openBots";
import { ActionsHost } from "./actions/ActionsHost";
import { api } from "./api";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { useShownAgent } from "./codingAgents";
import { hostWindow, openInMainWindow } from "./deepLinks";
import { PaneHeader } from "./components/PaneHeader";
import { SplitView } from "./components/SplitView";
import { NoProjectStage } from "./components/NoProjectStage";
import { DeviceRequest } from "./notices/Devices";
import { Notices } from "./components/Notices";
import { ResizeHandle } from "./components/ResizeHandle";
import { useCrewForm } from "./crew/crew";
import { DiscardWorktreeDialog } from "./components/ThreadWorktreeBar";
import { useLarge } from "./files/openFiles";
import { projectName } from "./modelLabels";
import { NO_PROJECT } from "./noProject";
import { SIDEBAR_MIN } from "./hooks/useColumns";
import {
  LINK,
  PANE,
  EMBEDDED,
} from "./app/shell";
import { useNotify } from "./app/useNotify";
import { useDialogs } from "./app/useDialogs";
import { useSelection } from "./app/useSelection";
import { useWorkspaceData } from "./app/useWorkspaceData";
import { useTurns } from "./app/useTurns";
import { useFetching } from "./app/useFetching";
import { useLayout } from "./app/useLayout";
import { useBuildRefresh } from "./app/useBuildRefresh";
import { useSidePanel } from "./app/useSidePanel";
import { useViewAddress } from "./app/useViewAddress";
import { useAppEvents } from "./app/useAppEvents";
import { useShownThread } from "./app/useShownThread";
import { useTimeline } from "./app/useTimeline";
import { useRoute } from "./app/useRoute";
import { useAttention } from "./app/useAttention";
import { useThreadActions } from "./app/useThreadActions";
import { useWorktree } from "./app/useWorktree";
import { useReading } from "./app/useReading";
import { useThemeAndZoom } from "./app/useThemeAndZoom";
import { useRecoveryNotice } from "./app/useRecoveryNotice";
import { useZoomControls } from "./app/useZoomControls";
import { useModels } from "./app/useModels";
import { useNoteSearch } from "./app/useNoteSearch";
import { useTerminalCommands } from "./app/useTerminalCommands";
import { useRefresh } from "./app/useRefresh";
import { useEventStream } from "./app/useEventStream";
import { useOpenView } from "./app/useOpenView";
import { useLiveWork } from "./app/useLiveWork";
import { useReadingPlace } from "./app/useReadingPlace";
import { useAppKeys } from "./app/useAppKeys";
import { useNavigation } from "./app/useNavigation";
import { useNewThread } from "./app/useNewThread";
import { useSideViews } from "./app/useSideViews";
import { useProjectActions } from "./app/useProjectActions";
import { useThreadList } from "./app/useThreadList";
import { useArena } from "./app/useArena";
import { usePlan } from "./app/usePlan";
import { useRouteSettings } from "./app/useRouteSettings";
import { useSend } from "./app/useSend";
import { useThreadControl } from "./app/useThreadControl";
import { useOutbox } from "./app/useOutbox";
import { useCompactAndGoal } from "./app/useCompactAndGoal";
import { useProjectWork } from "./app/useProjectWork";
import { useViewData } from "./app/useViewData";
import { useSidebarHandlers } from "./app/useSidebarHandlers";
import { useRowHandlers } from "./app/useRowHandlers";
import { useQuestions } from "./app/useQuestions";
import { useLedAndGoal } from "./app/useLedAndGoal";
import { useUpdateNote } from "./app/useUpdateNote";
import { useWorktreeBar } from "./app/useWorktreeBar";
import { useSidebarElement } from "./app/useSidebarElement";
import { Toolbar } from "./app/Toolbar";
import { ProjectTabs } from "./components/ProjectTabs";
import { MasterHeader } from "./app/MasterHeader";
import { Conversation } from "./app/Conversation";
import { OpeningStage } from "./app/OpeningStage";
import { SidePanel } from "./app/SidePanel";
import { AppDialogs } from "./app/AppDialogs";
import { ProjectDialogs } from "./app/ProjectDialogs";
import { AppCommandPalette } from "./app/AppCommandPalette";
import { FileOverlays } from "./app/FileOverlays";

const LoopThread = lazy(() => import("./components/LoopThread"));
const BotsHub = lazy(() => import("./components/BotsHub"));

export default function App() {
  const { setToast, toast, announcement, readOut, notify, copyText } = useNotify();
  const {
    activeSignIn, setActiveSignIn, shownAsks, activeSecretPrompt, setActiveSecretPrompt, closedSecretPrompts, showTelemetry,
    setShowTelemetry, showCmdK, setShowCmdK, showOrganizer, setShowOrganizer, setShowShortcuts, showShortcuts, setShowAutomations,
    showAutomations, compareRequest, setCompareRequest, activeArenaId, setActiveArenaId, activeArenaIdRef, setShowOnboarding,
    showOnboarding, setSetupAfterSettings, setupAfterSettings, setShowSettings, showSettings, setShowConnect, showConnect,
    settingsTab, usageThread, settingToShow, iconPickerProject, setIconPickerProject, setUpdates, updates, setShowWhatsNew,
    showWhatsNew, setWhatsNewIncoming, whatsNewIncoming, installingAppUpdate, setInstallingAppUpdate, noticeDismissedLocal,
    setNoticeDismissedLocal, openSettingsTab, setWorktreeToDiscard, worktreeToDiscard, setRewindTarget, rewindTarget,
    setEditTarget, editTarget, setTryAgainTarget, tryAgainTarget, setGlobalSearch, globalSearch, setBrowserInitialUrl,
    browserInitialUrl, browserSession, setBrowserSession, browserTask, setBrowserTask, setShowQuickOpen, showQuickOpen, addProject,
    setAddProject, intoProject, setIntoProject, showCrew, setShowCrew, setPullListOf, pullListOf, setJiraOf, jiraOf, setPastOf,
    pastOf, closeSecretPrompt, turnIntoProject,
  } = useDialogs();
  const {
    firstSelection, viewLoaded, setViewLoaded, selectedProjectId, setSelectedProjectId, selectedThreadId, setSelectedThreadId,
    selectedProjectIdRef, selectedThreadIdRef, selectionEpochRef, hasInitializedSelectionRef, selectedLaneId, setSelectedLaneId,
    selectedLaneIdRef,
  } = useSelection();
  const {
    sys, setSys, setTree, tree, setArrangement, arrangement, setProfiles, profiles, setActiveProfileId, activeProfileId,
    setDefaultThreadHost, defaultThreadHost, setClusterDevices, clusterDevices, treeLoaded, setTreeLoaded, setLoadedLane,
    activeLaneData, setLoadedThread, loadedProject, setLoadedProject, threadState, projectOnlyState, setLoadError, loadError,
    setModelsByProvider, modelsByProvider, nextThread, setNextThread, threadStateCacheRef, answers, news, threadStateRef,
    cacheThreadState, showThreadState, editThreadState, addSavedMessages, editTreeThread, editThread, editProject, treeRef,
  } = useWorkspaceData({
    selectedLaneId, selectedThreadId, selectedProjectId, selectedThreadIdRef,
  });
  const {
    turnsRef, liveTurnCountRef, setTurn, joinThread, endTurn, dropMessage, pendingEventsRef,
  } = useTurns({
    selectedThreadIdRef, threadStateRef, news, answers, editThreadState, refreshShown: (...args) => refreshShown(...args),
  });
  const { change, fetchThread, fetchProject, select, prefetchThread } = useFetching({
    selectedThreadIdRef, selectedProjectIdRef, setSelectedProjectId, selectionEpochRef, setSelectedThreadId, treeRef,
    threadStateRef, loadedProject, answers, setTree, setLoadedProject, showThreadState, news, threadStateCacheRef, setLoadedThread,
    turnsRef, setTurn, refreshNow: (...args) => refreshNow(...args),
  });
  /** The agent whose form is open. */
  const crewForm = useCrewForm();
  const {
    sidebarOpen, setSidebarOpen, boardExpanded, setBoardExpanded, setPanelOpen, panelOpen, panelTab, setPanelTab, wsSubTab,
    setWsSubTab, splitPanes, setSplitPanes, panelBeside, sidebarBeside, pageWidth, sidebarWidth, sidebarMax, setSidebarWidth,
    compact, panelWidth, panelMax, setPanelWidth, alone, resetLayout,
  } = useLayout({ firstSelection });
  useBuildRefresh({ notify });
  const {
    terminalMounted, insertIntoComposer, composerKey, setNavOpen, navOpen, navIsDrawer, sidebarInline, tightHeader, panelShown,
    agentsShown, navDrawerRef, panelDrawerRef, splitShown, splitShownRef, openPanel, toggleSidebar, toggleSidePanelTab, panelView,
    showPanelView,
  } = useSidePanel({
    selectedThreadIdRef, selectedProjectIdRef, selectedProjectId, panelBeside, setPanelOpen, panelOpen, panelTab, sidebarBeside,
    sidebarOpen, pageWidth, sidebarWidth, alone, splitPanes, setWsSubTab, setPanelTab, setSidebarOpen, wsSubTab,
    refreshTeamState: (...args) => refreshTeamState(...args),
  });
  const { workspaceLoaded, lastEntryRef } = useViewAddress({
    viewLoaded, selectedProjectId, selectedThreadId, sys, treeLoaded, panelOpen, panelTab, wsSubTab, splitPanes, setSplitPanes,
    openStartPage: (...args) => openStartPage(...args), openById: (...args) => openById(...args),
  });

  const shownAgent = useShownAgent();
  const largeFile = useLarge();
  useAppEvents({
    notify, setToast, setPullListOf, setJiraOf, setPastOf, setSelectedLaneId, openPanel, followLink: (...args) => followLink(...args),
    closePane: (...args) => closePane(...args), openById: (...args) => openById(...args),
  });
  const {
    showFile, followLink, activeState, activeThread, activeEnvironment, threadPulls, setPickedPull, shownPull, filePlace,
    filePlaceRef, activeStageKey, openLine,
  } = useShownThread({ notify, selectedProjectId, threadState, projectOnlyState, composerKey });
  const {
    loadingOlderMessages, loadOlder, handleLoadEarlier, setViewportItemId, viewportItemId, scroll, isMasterView, led, showFeed,
    feed, isQuiet, activeStreaming, turnRunning, between, readTimeline, setVisibleTimelineCount, visibleTimelineCount, findOpen,
    setFindOpen, setFindItemId, findItemId, setFindWords, findWords, jumpToTimelineItem, isAnyStreaming, unsentHere,
    queuedThoughts, timeline,
  } = useTimeline({
    notify, selectedThreadId, threadStateRef, showThreadState, tree, threadState, turnsRef, liveTurnCountRef, activeStageKey,
    activeThread, activeState,
  });
  const {
    activeThreadTreeNode, leader, chatName, leaderName, routeProject, providerId, hasRoute, model, effort, speed, mode, agentMode,
    policy, projectSandboxMode, threadSandboxOverride, openingName,
  } = useRoute({
    selectedThreadId, selectedProjectId, tree, nextThread, activeThread, activeState, isMasterView,
  });
  const { jumpToNextAttentionThread } = useAttention({
    notify, selectedThreadIdRef, tree, treeRef, activeThread, openThread: (...args) => openThread(...args),
  });
  const {
    setBtwByThread, btwByThread, handleExportThread, handleExportThreads, handleForkThread, handleBtw, handleCreateCheckpoint,
    rewindCheckpoint, editFromHere,
  } = useThreadActions({
    notify, selectionEpochRef, editThreadState, insertIntoComposer, activeThread,
    refreshThreadWorktreeStatus: (...args) => refreshThreadWorktreeStatus(...args),
    reloadThread: (...args) => reloadThread(...args), refreshAll: (...args) => refreshAll(...args),
    openThread: (...args) => openThread(...args),
  });
  const {
    worktreeStatusByThread, worktreeStatusLoading, refreshThreadWorktreeStatus, handleToggleWorkspaceMode, moveThread, workIn,
    reloadThread, restoreWorktree, bringBack, discardWorktree,
  } = useWorktree({
    notify, setWorktreeToDiscard, setRewindTarget, setEditTarget, setTryAgainTarget, selectedThreadIdRef, editThread, answers,
    threadStateCacheRef, change, activeThread, refreshAll: (...args) => refreshAll(...args),
    refreshNow: (...args) => refreshNow(...args),
  });
  const { handleSelectGlobalSearchHit } = useReading({
    notify, setGlobalSearch, selectedThreadIdRef, threadState, threadStateRef, fetchThread, panelBeside, insertIntoComposer,
    activeThread, scroll, loadOlder, jumpToTimelineItem, turnRunning, openProject: (...args) => openProject(...args),
    openById: (...args) => openById(...args),
  });
  const {
    chooseAgent, isAddedAgent, handleContextWindowChange, handleRouteChange, handlePolicyChange, handleProjectSandboxChange,
    handleSandboxPortsChange, handleThreadSandboxChange, handleMaxTokensChange, maxOutputTokens,
  } = useRouteSettings({
    notify, setShowSettings, selectedProjectIdRef, selectedThreadIdRef, sys, editThread, setNextThread, modelsByProvider,
    threadStateRef, editProject, setSys, change, activeThread, turnRunning, effort, providerId, policy, routeProject, model,
  });
  const { theme, setTheme, setZoom, zoom } = useThemeAndZoom();
  useRecoveryNotice({ notify, openSettingsTab });
  const { setZoomLevel, adjustBrowserZoom } = useZoomControls({
    notify, openSettingsTab, setWhatsNewIncoming, setShowWhatsNew, setZoom, zoom,
  });
  const { modelsAskedAt, ensureModels } = useModels({ setModelsByProvider, setDefaultThreadHost, setClusterDevices });
  const {
    repowiseReindexing, setRepowiseReindexing, recallLoading, setRecallLoading, setRecallError, recallError, rwLoading,
    setRwLoading, setRwError, rwError, setCardDraft, cardDraft, setSavingCard, savingCard, recallQ, setRecallQ, setRecallOut,
    recallOut, rwQ, setRwQ, setRwOut, rwOut,
  } = useNoteSearch({ selectedProjectId });
  const { terminalCommands } = useTerminalCommands({ openPanel });
  const {
    refreshStatusNow, refreshAll, refreshAllSoon, refreshShown, refreshNow, openSelected, showNewsSoon, refreshLane,
  } = useRefresh({
    notify, setShowOnboarding, setUpdates, selectedThreadIdRef, setViewLoaded, hasInitializedSelectionRef, selectedProjectIdRef,
    selectedLaneIdRef, answers, setSys, setTree, setProfiles, setActiveProfileId, setDefaultThreadHost, setArrangement,
    showThreadState, news, setTreeLoaded, setLoadError, treeRef, setLoadedProject, setLoadedLane, threadStateRef, select,
    fetchThread, fetchProject, loadAgain: (...args) => loadAgain(...args), landingIn: (...args) => landingIn(...args),
  });
  const { threadIsOpen, offline, eventSocketRef, outboxRef } = useEventStream({
    notify, readOut, activeArenaIdRef, openSettingsTab, closeSecretPrompt, selectedThreadIdRef, selectedLaneIdRef,
    selectedThreadId, treeRef, editTreeThread, news, answers, threadStateRef, threadStateCacheRef, editThreadState, setSys,
    addSavedMessages, pendingEventsRef, turnsRef, setTurn, joinThread, endTurn, dropMessage, splitShownRef, splitShown, led,
    setBtwByThread, refreshNow, showNewsSoon, refreshAllSoon, refreshShown, refreshAll, refreshStatusNow,
    threadTitle: (...args) => threadTitle(...args), openById: (...args) => openById(...args),
    loadArena: (...args) => loadArena(...args),
  });
  const { loadAgain } = useOpenView({
    selectedThreadId, selectedProjectId, selectedLaneId, providerId, ensureModels, setCardDraft, openSelected, refreshLane,
  });
  const { running, hasAnyLiveWork, waitingPages, signInPage } = useLiveWork({
    activeSignIn, setActiveSignIn, shownAsks, activeSecretPrompt, closedSecretPrompts, setActiveSecretPrompt, tree, sys,
    isAnyStreaming, refreshNow,
  });
  const { visitedRef } = useReadingPlace({
    selectedThreadId, threadStateRef, activeStageKey, scroll, setVisibleTimelineCount,
  });
  useAppKeys({
    copyText, iconPickerProject, setIconPickerProject, activeSecretPrompt, closeSecretPrompt, activeSignIn, setActiveSignIn,
    showCmdK, setShowCmdK, addProject, setAddProject, showCrew, setShowCrew, showWhatsNew, updates, setUpdates, setShowWhatsNew,
    showSettings, setShowSettings, showOrganizer, setShowOrganizer, showTelemetry, setShowTelemetry, setShowQuickOpen,
    setGlobalSearch, setShowShortcuts, setShowAutomations, openSettingsTab, selectedProjectIdRef, selectedThreadIdRef, tree,
    profiles, setPanelOpen, panelOpen, panelTab, wsSubTab, agentsShown, toggleSidePanelTab, toggleSidebar, lastEntryRef,
    activeThread, filePlaceRef, activeState, findOpen, setFindOpen, turnRunning, between, jumpToNextAttentionThread,
    handleExportThread, handleForkThread, adjustBrowserZoom, handleSelectProfile: (...args) => handleSelectProfile(...args),
    openThread: (...args) => openThread(...args), splitWithLastThread: (...args) => splitWithLastThread(...args),
    handleNewThread: (...args) => handleNewThread(...args), openDiffInspector: (...args) => openDiffInspector(...args),
    organizing: { organize: (...args) => organizing.organize(...args), openSnooze: (...args) => organizing.openSnooze(...args) },
    startRename: (...args) => startRename(...args), handleSettleThread: (...args) => handleSettleThread(...args),
    handleStopThread: (...args) => handleStopThread(...args),
  });
  const {
    handleSelectLane, landingIn, openProject, openStartPage, openThread, threadTitle, openInSplit, closePane, closeMainPane,
    splitWithLastThread, openById,
  } = useNavigation({
    notify, setShowOrganizer, selectedProjectId, setSelectedLaneId, selectedThreadIdRef, selectedThreadId, treeRef, editThread,
    answers, editTreeThread, select, alone, splitPanes, setSplitPanes, openPanel, setNavOpen, activeThread, refreshAllSoon,
    threadIsOpen, visitedRef,
  });
  const [replyHost, setReplyHost] = useState<HTMLDivElement | null>(null);
  const [botsHub, setBotsHub] = useState<BotsTarget | null>(null);
  useEffect(() => {
    const onOpen = (event: Event) => {
      const detail = (event as CustomEvent<BotsTarget>).detail ?? {};
      setNavOpen(false);
      setBotsHub(detail);
    };
    const onClose = () => setBotsHub(null);
    window.addEventListener("nb-open-bots", onOpen);
    window.addEventListener("nb-close-bots", onClose);
    window.addEventListener("nb-open-loops", onClose);
    window.addEventListener("nb-thread-started", onClose);
    return () => {
      window.removeEventListener("nb-open-bots", onOpen);
      window.removeEventListener("nb-close-bots", onClose);
      window.removeEventListener("nb-open-loops", onClose);
      window.removeEventListener("nb-thread-started", onClose);
    };
  }, [setNavOpen]);
  useEffect(() => {
    // Selecting another thread or project returns to conversation cleanly.
    if (selectedThreadId || selectedProjectId) setBotsHub(null);
  }, [selectedThreadId, selectedProjectId]);
  const loopView = useLoopNavigation({
    selectedProjectId, selectedThreadId, select, openStartPage, setNavOpen, setSelectedLaneId, refreshAllSoon, notify,
  });
  const {
    startThread, handleNewThread, handleChangeThreadHost, handleSetDefaultThreadHost,
  } = useNewThread({
    notify, selectedThreadIdRef, selectionEpochRef, nextThread, modelsByProvider, defaultThreadHost, setNextThread, threadStateRef,
    projectOnlyState, threadStateCacheRef, cacheThreadState, treeRef, editThread, setDefaultThreadHost, change, providerId, model,
    speed, hasRoute, effort, refreshAll, openThread,
  });
  const {
    teamState, openInBrowser, openDiffInspector, showPullRequest, openTeamInspector, refreshTeamState,
  } = useSideViews({
    setBrowserInitialUrl, setJiraOf, setPullListOf, selectedProjectIdRef, selectedThreadIdRef, selectedProjectId, setPanelOpen,
    setPanelTab, setWsSubTab, openPanel, setPickedPull,
  });
  const {
    handleSelectProfile, handleMoveProjectProfile, handleToggleMaster, handleMakeMaster, handleTogglePin, handleRenameProject,
    handleHideProject, handleDeleteProject, handleQuickCreateProfile,
  } = useProjectActions({
    notify, selectionEpochRef, selectedProjectIdRef, setActiveProfileId, activeProfileId, editProject, profiles, treeRef, tree,
    setProfiles, change, select, activeThread, refreshAll, openThread, closePane,
  });
  const {
    organizing, editingHeaderTitle, setEditingHeaderTitle, headerTitleDraft, setHeaderTitleDraft, headerRenameRef, startRename,
    handleRenameThread, handleSettleThread, handleRestoreThread, handleDeleteThread,
  } = useThreadList({
    notify, selectedThreadId, selectedThreadIdRef, selectedProjectIdRef, setSelectedThreadId, treeRef, tree, setTree,
    editThreadState, arrangement, setArrangement, change, select, activeThread, refreshAll, openById, closePane, threadTitle,
  });
  const { arenaMatrix, arenaLoading, loadArena, handleCompare } = useArena({
    notify, activeArenaIdRef, activeArenaId, compareRequest, setCompareRequest, selectedProjectId, selectedThreadId, setSplitPanes,
    alone, providerId, model, effort, refreshAll, openById,
  });
  const {
    planBusy, handleUpdatePlan, handleApprovePlan, handleRevisePlan, handlePlanStepStatus, handleModeChange, handleStartBuilding,
    goal, plan,
  } = usePlan({
    notify, selectedThreadIdRef, selectedProjectIdRef, editThreadState, setNextThread, editThread, threadState, change,
    turnRunning, timeline, mode, refreshShown, giveBack: (...args) => giveBack(...args),
    handleSend: (...args) => handleSend(...args),
  });
  const {
    giveBack, openModelPicker, runDirectMessage, handleStopThread, spawnAgent, handleDispatchSubagent, handleDeleteThought,
    handleEditQueued, handleTakeBack, handleDispatchQueuedThought, handleQueueMessage, handleSteerThread, askAgent,
    handleSendQueuedNow, handleStopAndSend, handleSend,
  } = useSend({
    notify, setShowOnboarding, selectedThreadIdRef, selectedProjectIdRef, threadStateRef, editThread, editTreeThread,
    editThreadState, sys, answers, setLoadedProject, turnsRef, setTurn, endTurn, dropMessage, change, insertIntoComposer,
    composerKey, activeThread, scroll, turnRunning, providerId, model, effort, maxOutputTokens, refreshShown, refreshAll,
    refreshNow, startThread, handleGoal: (...args) => handleGoal(...args),
  });
  const {
    handleLead, handleRouteOfLed, handleStopBackground, handleDispatchThread,
  } = useThreadControl({
    notify, editThread, modelsByProvider, editThreadState, change, activeThread, providerId, model, effort, refreshAll, openById,
  });
  const { takeOutUnsent, handleEditUnsent } = useOutbox({ notify, sys, refreshNow, outboxRef, giveBack });
  const {
    compactingThreads, handleCompactThread, handleCancelCompactThread, handleToggleAutoCompact, handleGoal, handleGoalLimit,
  } = useCompactAndGoal({
    notify, selectedThreadIdRef, editThreadState, sys, setSys, activeThread, refreshShown, refreshStatusNow,
  });
  const {
    sweeping, syncingDrive, handleSweep, handleRollover, handleSyncDrive, handleSaveCard, handleChangeBoard, handleDecideApproval,
    handleDismissFinding, handleDispatchFinding,
  } = useProjectWork({
    notify, selectedProjectId, setPanelTab, setWsSubTab, setPanelOpen, cardDraft, setSavingCard, setCardDraft, refreshNow,
    refreshShown, refreshAll, handleSelectLane, spawnAgent,
  });
  const {
    cardText, openFindings, pendingApprovals, activeLanes, finishedLanes, taskAnswered, laneApprovals, contextStats,
    projectChoices, modelCatalog, diffStats,
  } = useViewData({
    selectedLaneId, activeLaneData, sys, modelsByProvider, tree, activeState, activeStageKey, activeThread, scroll, timeline,
    setViewportItemId, visibleTimelineCount, isMasterView, activeStreaming, providerId, worktreeStatusByThread, ensureModels,
    cardDraft,
  });
  const { leaveNav, masterOn, sidebarOn } = useSidebarHandlers({
    notify, copyText, setGlobalSearch, setShowCmdK, setShowTelemetry, setAddProject, openSettingsTab, turnIntoProject,
    setShowOrganizer, setShowAutomations, setIconPickerProject, prefetchThread, alone, setNavOpen, toggleSidebar,
    handleExportThreads, handleForkThread, handleExportThread, adjustBrowserZoom, openProject, openThread, handleSelectLane,
    openInSplit, handleSetDefaultThreadHost, handleNewThread, handleMakeMaster, handleSelectProfile, handleQuickCreateProfile,
    handleMoveProjectProfile, handleToggleMaster, handleTogglePin, handleRenameProject, handleHideProject, handleDeleteProject,
    organizing, handleRestoreThread, handleDeleteThread, handleStopThread, handleLead,
  });
  const { promptOf, rowOn, waiting, composerOn } = useRowHandlers({
    notify, setEditTarget, setTryAgainTarget, openSettingsTab, setShowCrew, setCompareRequest, selectedProjectId, selectedThreadId,
    threadState, setTree, tree, insertIntoComposer, openPanel, activeState, activeThread, timeline, turnRunning, scroll,
    isMasterView, providerId, handleForkThread, handleBtw, setBtwByThread, handleToggleWorkspaceMode, workIn, isAddedAgent,
    handlePolicyChange, handleProjectSandboxChange, handleSandboxPortsChange, handleThreadSandboxChange, handleRouteChange,
    handleMaxTokensChange, handleContextWindowChange, ensureModels, refreshShown, handleSelectLane, handleNewThread,
    openDiffInspector, handleModeChange, handleStartBuilding, askAgent, handleTakeBack, handleSend, openModelPicker,
    handleSteerThread, handleQueueMessage, handleStopThread, handleDispatchSubagent, handleEditQueued, handleStopAndSend,
    handleCompactThread, handleCancelCompactThread, handleToggleAutoCompact, handleRollover,
  });
  const { closedQuestion, lastReply, questionFor, answerTurn } = useQuestions({
    notify, editTreeThread, turnsRef, setTurn, activeThread, timeline, turnRunning, activeStreaming, led, activeThreadTreeNode,
    refreshShown, openById, handleSend, composerOn,
  });
  const { planReady, suggestion, ledOn, ledCatalog, goalLine } = useLedAndGoal({
    notify, selectedThreadId, sys, modelsByProvider, insertIntoComposer, activeThread, timeline, turnRunning, between,
    queuedThoughts, showFeed, activeThreadTreeNode, ensureModels, openById, handleSelectLane, goal, handleStopThread,
    handleRouteOfLed, handleLead, handleGoal, handleGoalLimit, handleDecideApproval, answerTurn,
  });
  const { noteInSidebar, updateNote } = useUpdateNote({
    updates, noticeDismissedLocal, showSettings, showOnboarding, showWhatsNew, showOrganizer, setWhatsNewIncoming, setShowWhatsNew,
    setNoticeDismissedLocal, setUpdates, sidebarInline, navIsDrawer,
  });
  const { worktreeBar } = useWorktreeBar({
    notify, setWorktreeToDiscard, sys, activeThread, threadPulls, moveThread, workIn, worktreeStatusByThread,
    worktreeStatusLoading, refreshThreadWorktreeStatus, reloadThread, restoreWorktree, openDiffInspector,
  });
  const { sidebar } = useSidebarElement({
    updates, selectedThreadId, selectedProjectId, selectedLaneId, tree, profiles, activeProfileId, clusterDevices,
    defaultThreadHost, sys, arrangement, sidebarWidth, workspaceLoaded, zoom, sidebarOn, masterOn, noteInSidebar, updateNote,
  });

  return (
    <div
      data-app-shell="full-fill"
      className="flex h-full w-full overflow-hidden bg-[var(--bg)] text-[var(--fg)]"
    >
      {/* LEFT SIDEBAR: ACTIVE PROJECTS > MASTER/THREADS > EPHEMERAL LIVE SUBAGENTS */}
      {sidebarInline && (
        <>
          {sidebar}
          <ResizeHandle
            label="Resize sidebar"
            value={sidebarWidth}
            min={SIDEBAR_MIN}
            max={sidebarMax}
            onChange={setSidebarWidth}
            onReset={() => setSidebarWidth()}
            onClose={() => setSidebarOpen(false)}
          />
        </>
      )}

      {navIsDrawer && navOpen && (
        <>
          <div className="nb-scrim" data-drawer-scrim="nav" onClick={() => setNavOpen(false)} />
          <div
            ref={navDrawerRef}
            role="dialog"
            aria-modal="true"
            aria-label="Projects and threads"
            tabIndex={-1}
            data-drawer="nav"
            className="nb-drawer nb-drawer-left border-r border-[var(--border)]"
          >
            {sidebar}
          </div>
        </>
      )}

      {/* MAIN STAGE */}
      <div inert={navIsDrawer && navOpen} className="flex min-w-0 flex-1 flex-col bg-[var(--bg)]">
        {PANE && (
          <PaneHeader
            title={activeThread ? (isMasterView ? "Master" : activeThread.title) : (activeThreadTreeNode?.thread.title ?? "Thread")}
            project={activeState?.project.title ?? ""}
            model={activeThread?.model ?? ""}
            running={turnRunning}
            onOpenFull={() => LINK.threadId && openInMainWindow({ threadId: LINK.threadId })}
            onClose={
              EMBEDDED
                ? () =>
                    hostWindow()?.dispatchEvent(
                      new CustomEvent("nb-pane-close", { detail: { threadId: LINK.threadId } }),
                    )
                : undefined
            }
          />
        )}
        {/* UNIFIED TRANSLUCENT 48px MACOS TOOLBAR */}
        {!PANE && (
        <Toolbar
          notify={notify} setActiveSignIn={setActiveSignIn} setActiveSecretPrompt={setActiveSecretPrompt}
          setIconPickerProject={setIconPickerProject} openSettingsTab={openSettingsTab} setRewindTarget={setRewindTarget}
          setGlobalSearch={setGlobalSearch} turnIntoProject={turnIntoProject} selectedProjectId={selectedProjectId} sys={sys}
          tree={tree} profiles={profiles} defaultThreadHost={defaultThreadHost} clusterDevices={clusterDevices}
          threadState={threadState} boardExpanded={boardExpanded} setBoardExpanded={setBoardExpanded}
          setPanelOpen={setPanelOpen} panelOpen={panelOpen} setPanelTab={setPanelTab} setWsSubTab={setWsSubTab}
          compact={compact} alone={alone} navOpen={navOpen} navIsDrawer={navIsDrawer} sidebarInline={sidebarInline}
          tightHeader={tightHeader} toggleSidebar={toggleSidebar} panelView={panelView} activeState={activeState}
          activeThread={activeThread} threadPulls={threadPulls} isMasterView={isMasterView} activeStreaming={activeStreaming}
          turnRunning={turnRunning} setFindOpen={setFindOpen} leader={leader} leaderName={leaderName}
          handleCreateCheckpoint={handleCreateCheckpoint} running={running} hasAnyLiveWork={hasAnyLiveWork}
          waitingPages={waitingPages} handleSelectLane={handleSelectLane} openThread={openThread}
          splitWithLastThread={splitWithLastThread} openById={openById} handleChangeThreadHost={handleChangeThreadHost}
          handleSetDefaultThreadHost={handleSetDefaultThreadHost} teamState={teamState} openInBrowser={openInBrowser}
          showPullRequest={showPullRequest} openTeamInspector={openTeamInspector} handleMakeMaster={handleMakeMaster}
          organizing={organizing} editingHeaderTitle={editingHeaderTitle} setEditingHeaderTitle={setEditingHeaderTitle}
          headerTitleDraft={headerTitleDraft} setHeaderTitleDraft={setHeaderTitleDraft} headerRenameRef={headerRenameRef}
          startRename={startRename} handleRenameThread={handleRenameThread} handleSettleThread={handleSettleThread}
          pendingApprovals={pendingApprovals} activeLanes={activeLanes}
        />
        )}

        {!EMBEDDED && <DeviceRequest />}

        {/* Show compact workspace breadcrumb + Master Focus strip ONLY on Master view (saves 32px vertical height on every task chat!) */}
        <MasterHeader
          notify={notify} setShowOrganizer={setShowOrganizer} tree={tree} boardExpanded={boardExpanded}
          setBoardExpanded={setBoardExpanded} activeState={activeState} isMasterView={isMasterView}
          queuedThoughts={queuedThoughts} policy={policy} handlePolicyChange={handlePolicyChange}
          handleDispatchSubagent={handleDispatchSubagent} handleDeleteThought={handleDeleteThought}
          handleSendQueuedNow={handleSendQueuedNow} handleDispatchThread={handleDispatchThread} sweeping={sweeping}
          handleSweep={handleSweep} handleRollover={handleRollover} handleChangeBoard={handleChangeBoard}
        />

        {splitShown.length === 0 && worktreeBar}
        {worktreeToDiscard && (
          <DiscardWorktreeDialog
            thread={worktreeToDiscard}
            status={worktreeStatusByThread[worktreeToDiscard.id] ?? null}
            onDiscard={() => discardWorktree(worktreeToDiscard)}
            onClose={() => setWorktreeToDiscard(null)}
          />
        )}

        {/* CENTER MASTER/THREAD CANVAS + STREAMLINED 3-TAB RIGHT SIDE PANEL */}
        <div className="flex min-h-0 flex-1 overflow-hidden">
          <SplitView
            panes={splitShown}
            titleFor={threadTitle}
            mainTitle={
              selectedThreadId ? threadTitle(selectedThreadId) : (activeState?.project.title ?? "Project")
            }
            onCloseMain={closeMainPane}
          >
            {splitShown.length > 0 && worktreeBar}
          <div className="nb-stage-cq relative flex min-h-0 min-w-0 flex-1 flex-col">
            {botsHub ? (
              <Suspense fallback={<div className="p-4 text-xs text-[var(--fg-muted)]">Opening Bots Command Center…</div>}>
                <BotsHub
                  currentProjectId={botsHub.projectId ?? selectedProjectId}
                  initialBotId={botsHub.botId}
                  onOpenThread={openById}
                  onClose={() => setBotsHub(null)}
                />
              </Suspense>
            ) : (
            <ProjectTabs projectId={activeState?.project.id ?? ""} chat={activeState && activeThread && isMasterView && !PANE ? {
              id: activeThread.id, title: activeState.project.title, goal, busy: turnRunning, assign: handleDispatchThread, policy,
              inspect: (workerId) => {
                if (workerId.startsWith("thr_")) openById(workerId);
                else {
                  setSelectedLaneId(workerId);
                  openPanel("agents");
                }
              },
              needsYou: !!questionFor(activeThread) || !!goal?.waiting || activeThreadTreeNode?.live_status === "input" ||
                activeThreadTreeNode?.live_status === "approval" ||
                pendingApprovals.some(a => a.project_id === activeState.project.id && (!a.thread_id || a.thread_id === activeThread.id)),
            } : undefined}>
            <ErrorBoundary scope="panel" label="This view" resetKey={activeStageKey}>
            {loopView && activeState?.project.id === loopView.projectId && (
              <Suspense fallback={<div className="p-3 text-xs">Opening loop…</div>}>
                <LoopThread key={loopView.loopId ?? loopView.projectId}
                  replyHost={replyHost} initiallyExpanded={loopView.showBoard} initialId={loopView.loopId} projectId={loopView.projectId}
                  projectName={activeState.project.title} onOpenSource={openById} onOpenLane={handleSelectLane}
                  onSelect={loopView.open} onClose={loopView.close} onRefresh={refreshAllSoon} />
              </Suspense>
            )}
            {loopView && !loopView.loopId ? null : activeState ? <Conversation
              loopReplyRef={loopView?.loopId ? setReplyHost : undefined}
              notify={notify} activeArenaId={activeArenaId} setActiveArenaId={setActiveArenaId}
              openSettingsTab={openSettingsTab} selectedThreadId={selectedThreadId} sys={sys} threadState={threadState}
              modelsByProvider={modelsByProvider} setPanelOpen={setPanelOpen} setPanelTab={setPanelTab}
              setWsSubTab={setWsSubTab} composerKey={composerKey} activeState={activeState} activeThread={activeThread}
              activeEnvironment={activeEnvironment} loadingOlderMessages={loadingOlderMessages} loadOlder={loadOlder}
              handleLoadEarlier={handleLoadEarlier} viewportItemId={viewportItemId} scroll={scroll} isMasterView={isMasterView}
              led={led} feed={feed} isQuiet={isQuiet} activeStreaming={activeStreaming} turnRunning={turnRunning}
              between={between} readTimeline={readTimeline} visibleTimelineCount={visibleTimelineCount} findOpen={findOpen}
              setFindOpen={setFindOpen} setFindItemId={setFindItemId} findItemId={findItemId} setFindWords={setFindWords}
              findWords={findWords} jumpToTimelineItem={jumpToTimelineItem} unsentHere={unsentHere}
              queuedThoughts={queuedThoughts} timeline={timeline} activeThreadTreeNode={activeThreadTreeNode}
              chatName={chatName} routeProject={routeProject} providerId={providerId} model={model} effort={effort}
              speed={speed} mode={mode} agentMode={agentMode} policy={policy} projectSandboxMode={projectSandboxMode}
              threadSandboxOverride={threadSandboxOverride} btwByThread={btwByThread} offline={offline} outboxRef={outboxRef}
              handleSelectLane={handleSelectLane} openById={openById} handleToggleMaster={handleToggleMaster}
              planBusy={planBusy} handleUpdatePlan={handleUpdatePlan} handleApprovePlan={handleApprovePlan}
              handleRevisePlan={handleRevisePlan} handlePlanStepStatus={handlePlanStepStatus} plan={plan}
              handleDeleteThought={handleDeleteThought} handleEditQueued={handleEditQueued}
              handleDispatchQueuedThought={handleDispatchQueuedThought} handleSendQueuedNow={handleSendQueuedNow}
              handleStopBackground={handleStopBackground} takeOutUnsent={takeOutUnsent} handleEditUnsent={handleEditUnsent}
              compactingThreads={compactingThreads} handleSweep={handleSweep} handleDecideApproval={handleDecideApproval}
              pendingApprovals={pendingApprovals} activeLanes={activeLanes} taskAnswered={taskAnswered}
              contextStats={contextStats} diffStats={diffStats} rowOn={rowOn} waiting={waiting} composerOn={composerOn}
              closedQuestion={closedQuestion} lastReply={lastReply} questionFor={questionFor} planReady={planReady}
              suggestion={suggestion} ledOn={ledOn} ledCatalog={ledCatalog} goalLine={goalLine}
            /> : loadError || selectedThreadId || selectedProjectId || !workspaceLoaded ? (
              <OpeningStage loadError={loadError} openingName={openingName} loadAgain={loadAgain} />
            ) : (
              <NoProjectStage first={tree.length === 0} onAddProject={setAddProject} onSearch={() => setShowCmdK(true)} onSetUp={() => setShowOnboarding(true)} onAsk={() => void handleNewThread(NO_PROJECT)} />
            )}
            </ErrorBoundary>
            </ProjectTabs>
            )}
          </div>
          </SplitView>

          {/* APPLE-MINIMAL RIGHT SIDE PANEL: LIVE (Browser + Computer Use) | SUBAGENTS | WORKSPACE (Terminal moved to ⌘J) */}
          {panelShown && activeState && (
            <SidePanel
              notify={notify} setActiveSignIn={setActiveSignIn} openSettingsTab={openSettingsTab}
              setBrowserInitialUrl={setBrowserInitialUrl} browserInitialUrl={browserInitialUrl} browserSession={browserSession}
              setBrowserSession={setBrowserSession} browserTask={browserTask} setBrowserTask={setBrowserTask}
              setShowCrew={setShowCrew} selectedLaneId={selectedLaneId} setSelectedLaneId={setSelectedLaneId} sys={sys}
              activeLaneData={activeLaneData} setPanelOpen={setPanelOpen} panelTab={panelTab} wsSubTab={wsSubTab}
              panelBeside={panelBeside} panelWidth={panelWidth} panelMax={panelMax} setPanelWidth={setPanelWidth}
              terminalMounted={terminalMounted} insertIntoComposer={insertIntoComposer} composerKey={composerKey}
              panelDrawerRef={panelDrawerRef} openPanel={openPanel} panelView={panelView} showPanelView={showPanelView}
              activeState={activeState} activeThread={activeThread} threadPulls={threadPulls} shownPull={shownPull}
              filePlace={filePlace} openLine={openLine} turnRunning={turnRunning} repowiseReindexing={repowiseReindexing}
              setRepowiseReindexing={setRepowiseReindexing} recallLoading={recallLoading} setRecallLoading={setRecallLoading}
              setRecallError={setRecallError} recallError={recallError} rwLoading={rwLoading} setRwLoading={setRwLoading}
              setRwError={setRwError} rwError={rwError} setCardDraft={setCardDraft} cardDraft={cardDraft}
              savingCard={savingCard} recallQ={recallQ} setRecallQ={setRecallQ} setRecallOut={setRecallOut}
              recallOut={recallOut} rwQ={rwQ} setRwQ={setRwQ} setRwOut={setRwOut} rwOut={rwOut}
              terminalCommands={terminalCommands} refreshShown={refreshShown} refreshNow={refreshNow} refreshLane={refreshLane}
              waitingPages={waitingPages} handleSelectLane={handleSelectLane} openThread={openThread} teamState={teamState}
              showPullRequest={showPullRequest} refreshTeamState={refreshTeamState} syncingDrive={syncingDrive}
              handleSyncDrive={handleSyncDrive} handleSaveCard={handleSaveCard} handleDecideApproval={handleDecideApproval}
              handleDismissFinding={handleDismissFinding} handleDispatchFinding={handleDispatchFinding} cardText={cardText}
              openFindings={openFindings} pendingApprovals={pendingApprovals} activeLanes={activeLanes}
              finishedLanes={finishedLanes} laneApprovals={laneApprovals} lastReply={lastReply}
            />
          )}
        </div>
      </div>

      {/* GLOBAL CROSS-PROJECT FTS5 SEARCH SPOTLIGHT (⌘⇧F) */}
      <AppDialogs
        notify={notify} activeSignIn={activeSignIn} setActiveSignIn={setActiveSignIn} activeSecretPrompt={activeSecretPrompt}
        showTelemetry={showTelemetry} setShowTelemetry={setShowTelemetry} showOrganizer={showOrganizer}
        setShowOrganizer={setShowOrganizer} setShowShortcuts={setShowShortcuts} showShortcuts={showShortcuts}
        setShowAutomations={setShowAutomations} showAutomations={showAutomations} compareRequest={compareRequest}
        setCompareRequest={setCompareRequest} activeArenaId={activeArenaId} setActiveArenaId={setActiveArenaId}
        setShowOnboarding={setShowOnboarding} showOnboarding={showOnboarding} setSetupAfterSettings={setSetupAfterSettings}
        setupAfterSettings={setupAfterSettings} setShowSettings={setShowSettings} showSettings={showSettings}
        setShowConnect={setShowConnect} showConnect={showConnect} settingsTab={settingsTab} usageThread={usageThread}
        settingToShow={settingToShow} iconPickerProject={iconPickerProject} setIconPickerProject={setIconPickerProject}
        setUpdates={setUpdates} updates={updates} setShowWhatsNew={setShowWhatsNew} showWhatsNew={showWhatsNew}
        setWhatsNewIncoming={setWhatsNewIncoming} whatsNewIncoming={whatsNewIncoming} installingAppUpdate={installingAppUpdate}
        setInstallingAppUpdate={setInstallingAppUpdate} setNoticeDismissedLocal={setNoticeDismissedLocal}
        openSettingsTab={openSettingsTab} setRewindTarget={setRewindTarget} rewindTarget={rewindTarget}
        setEditTarget={setEditTarget} editTarget={editTarget} setTryAgainTarget={setTryAgainTarget}
        tryAgainTarget={tryAgainTarget} setGlobalSearch={setGlobalSearch} globalSearch={globalSearch}
        setBrowserSession={setBrowserSession} addProject={addProject} setAddProject={setAddProject} intoProject={intoProject}
        setIntoProject={setIntoProject} showCrew={showCrew} setShowCrew={setShowCrew} closeSecretPrompt={closeSecretPrompt}
        selectedProjectId={selectedProjectId} selectedThreadId={selectedThreadId} sys={sys} profiles={profiles}
        activeProfileId={activeProfileId} clusterDevices={clusterDevices} threadStateCacheRef={threadStateCacheRef}
        answers={answers} editProject={editProject} select={select} crewForm={crewForm} resetLayout={resetLayout}
        insertIntoComposer={insertIntoComposer} openPanel={openPanel} shownAgent={shownAgent} activeState={activeState}
        activeThread={activeThread} providerId={providerId} model={model} effort={effort} speed={speed}
        rewindCheckpoint={rewindCheckpoint} editFromHere={editFromHere} bringBack={bringBack}
        handleSelectGlobalSearchHit={handleSelectGlobalSearchHit} chooseAgent={chooseAgent}
        handleRouteChange={handleRouteChange} theme={theme} setTheme={setTheme} zoom={zoom} setZoomLevel={setZoomLevel}
        adjustBrowserZoom={adjustBrowserZoom} modelsAskedAt={modelsAskedAt} refreshAll={refreshAll} refreshNow={refreshNow}
        signInPage={signInPage} openProject={openProject} openById={openById} arenaMatrix={arenaMatrix}
        arenaLoading={arenaLoading} loadArena={loadArena} handleCompare={handleCompare} runDirectMessage={runDirectMessage}
        askAgent={askAgent} syncingDrive={syncingDrive} handleSyncDrive={handleSyncDrive} projectChoices={projectChoices}
        modelCatalog={modelCatalog} leaveNav={leaveNav} promptOf={promptOf}
      />

      {!noteInSidebar && updateNote}

      <ActionsHost
        titleOf={(id) => projectName(tree.find((node) => node.project.id === id)?.project.title ?? "this project")}
        terminalShown={panelOpen && panelTab === "terminal"}
        onShowTerminal={(id) => {
          if (id !== selectedProjectId) openProject(id);
          openPanel("terminal");
        }}
        onOpenAddress={openInBrowser}
        onUseSettings={(id, settings) => change(() => editProject(id, settings), () => api.updateProject(id, settings))}
        onNotify={notify}
      />

      <ProjectDialogs
        openSettingsTab={openSettingsTab} setPullListOf={setPullListOf} pullListOf={pullListOf} setJiraOf={setJiraOf}
        jiraOf={jiraOf} setPastOf={setPastOf} pastOf={pastOf} selectedProjectId={selectedProjectId} tree={tree}
        openProject={openProject} openThread={openThread} showPullRequest={showPullRequest}
      />

      {/* COMMAND PALETTE (⌘K — eager 0ms instant mount!) */}
      {showCmdK && (
        <AppCommandPalette
          notify={notify} copyText={copyText} setShowCmdK={setShowCmdK} setShowOrganizer={setShowOrganizer}
          setShowShortcuts={setShowShortcuts} setShowAutomations={setShowAutomations} setCompareRequest={setCompareRequest}
          setShowOnboarding={setShowOnboarding} setShowWhatsNew={setShowWhatsNew} setWhatsNewIncoming={setWhatsNewIncoming}
          openSettingsTab={openSettingsTab} setGlobalSearch={setGlobalSearch} setBrowserTask={setBrowserTask}
          setShowQuickOpen={setShowQuickOpen} setAddProject={setAddProject} setShowCrew={setShowCrew}
          turnIntoProject={turnIntoProject} selectedProjectId={selectedProjectId} sys={sys} tree={tree}
          setPanelOpen={setPanelOpen} setPanelTab={setPanelTab} setWsSubTab={setWsSubTab} alone={alone}
          toggleSidebar={toggleSidebar} toggleSidePanelTab={toggleSidePanelTab} activeThread={activeThread}
          jumpToNextAttentionThread={jumpToNextAttentionThread} handleExportThread={handleExportThread}
          handleForkThread={handleForkThread} handleSelectLane={handleSelectLane} openProject={openProject}
          openThread={openThread} splitWithLastThread={splitWithLastThread} handleNewThread={handleNewThread}
          handleToggleMaster={handleToggleMaster} organizing={organizing} startRename={startRename}
          handleSettleThread={handleSettleThread} handleSyncDrive={handleSyncDrive}
        />
      )}

      {organizing.menus}

      <Notices
        toast={toast}
        announcement={announcement}
        onDismiss={() => setToast(null)}
        offline={offline && !EMBEDDED}
        onRetry={() => eventSocketRef.current?.retry()}
      />

      <FileOverlays
        notify={notify} setShowQuickOpen={setShowQuickOpen} showQuickOpen={showQuickOpen} openPanel={openPanel}
        largeFile={largeFile} showFile={showFile} followLink={followLink} filePlace={filePlace}
      />
    </div>
  );
}
