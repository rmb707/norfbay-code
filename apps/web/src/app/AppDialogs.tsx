import type { LoopTarget } from "../openLoops";
import { DeviceRequest } from "../notices/Devices";
import { lazy, Suspense, useEffect, useState } from "react";
import { api, errorText } from "../api";
import { RewindDialog } from "../components/CheckpointRewindBar";
import { LoseAnyway, orLose } from "../components/LoseAnyway";
import { EditFromHere } from "../components/EditFromHere";
import { SelectionBar } from "../components/SelectionBar";
import { TryAgain } from "../components/TryAgain";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { installAppUpdate } from "../appUpdate";
import { GlobalSearchModal } from "../components/GlobalSearchModal";
import { ProjectIconModal } from "../components/ProjectIconModal";
import { ShortcutSheet } from "../components/ShortcutSheet";
import { showCrewForm } from "../crew/crew";
import { projectName } from "../modelLabels";
import { NO_PROJECT } from "../noProject";
import { EMBEDDED } from "./shell";
import {
  PANEL_LOADING,
  AutomationsPanel,
  CompareModelsDialog,
  CompareArena,
  CreateProjectModal,
  KeychainPromptSheet,
  OnboardingWizard,
  SkillsSection,
  PrivateRouter,
  RemoteAccess,
  TailscaleConnectModal,
  SettingsModal,
  SignInSheet,
  TelemetryPopover,
  WhatsNewModal,
  CrewRoster,
  CrewForm,
  AgentsDialog,
  WorkspaceOrganizer,
} from "./panels";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSelection } from "./useSelection";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useFetching } from "./useFetching";
import type { useLayout } from "./useLayout";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";
import type { useRoute } from "./useRoute";
import type { useThreadActions } from "./useThreadActions";
import type { useWorktree } from "./useWorktree";
import type { useReading } from "./useReading";
import type { useThemeAndZoom } from "./useThemeAndZoom";
import type { useZoomControls } from "./useZoomControls";
import type { useModels } from "./useModels";
import type { useRefresh } from "./useRefresh";
import type { useLiveWork } from "./useLiveWork";
import type { useNavigation } from "./useNavigation";
import type { useArena } from "./useArena";
import type { useRouteSettings } from "./useRouteSettings";
import type { useSend } from "./useSend";
import type { useProjectWork } from "./useProjectWork";
import type { useViewData } from "./useViewData";
import type { useSidebarHandlers } from "./useSidebarHandlers";
import type { useRowHandlers } from "./useRowHandlers";

/** Search, sheets and the windows that open over the app. */
const LoopsPanel = lazy(() => import("../components/LoopsPanel").then(({ LoopsPanel }) => ({ default: LoopsPanel })));

export function AppDialogs({
  notify, activeSignIn, setActiveSignIn, activeSecretPrompt, showTelemetry, setShowTelemetry, showOrganizer, setShowOrganizer,
  setShowShortcuts, showShortcuts, setShowAutomations, showAutomations, compareRequest, setCompareRequest, activeArenaId,
  setActiveArenaId, setShowOnboarding, showOnboarding, setSetupAfterSettings, setupAfterSettings, setShowSettings, showSettings,
  setShowConnect, showConnect, settingsTab, usageThread, settingToShow, iconPickerProject, setIconPickerProject, setUpdates,
  updates, setShowWhatsNew, showWhatsNew, setWhatsNewIncoming, whatsNewIncoming, installingAppUpdate, setInstallingAppUpdate,
  setNoticeDismissedLocal, openSettingsTab, setRewindTarget, rewindTarget, setEditTarget, editTarget, setTryAgainTarget,
  tryAgainTarget, setGlobalSearch, globalSearch, setBrowserSession, addProject, setAddProject, intoProject, setIntoProject,
  showCrew, setShowCrew, closeSecretPrompt, selectedProjectId, selectedThreadId, sys, profiles, activeProfileId, clusterDevices,
  threadStateCacheRef, answers, editProject, select, crewForm, resetLayout, insertIntoComposer, openPanel, shownAgent,
  activeState, activeThread, providerId, model, effort, speed, rewindCheckpoint, editFromHere, bringBack,
  handleSelectGlobalSearchHit, chooseAgent, handleRouteChange, theme, setTheme, zoom, setZoomLevel, adjustBrowserZoom,
  handleSelectLane, modelsAskedAt, refreshAll, refreshNow, signInPage, openProject, openById, arenaMatrix, arenaLoading, loadArena, handleCompare,
  runDirectMessage, askAgent, syncingDrive, handleSyncDrive, projectChoices, modelCatalog, leaveNav, promptOf,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<
    ReturnType<typeof useDialogs>,
    "activeSignIn" | "setActiveSignIn" | "activeSecretPrompt" | "showTelemetry" | "setShowTelemetry" | "showOrganizer"
    | "setShowOrganizer" | "setShowShortcuts" | "showShortcuts" | "setShowAutomations" | "showAutomations"
    | "compareRequest" | "setCompareRequest" | "activeArenaId" | "setActiveArenaId" | "setShowOnboarding"
    | "showOnboarding" | "setSetupAfterSettings" | "setupAfterSettings" | "setShowSettings" | "showSettings"
    | "setShowConnect" | "showConnect" | "settingsTab" | "usageThread" | "settingToShow" | "iconPickerProject"
    | "setIconPickerProject" | "setUpdates" | "updates" | "setShowWhatsNew" | "showWhatsNew" | "setWhatsNewIncoming"
    | "whatsNewIncoming" | "installingAppUpdate" | "setInstallingAppUpdate" | "setNoticeDismissedLocal"
    | "openSettingsTab" | "setRewindTarget" | "rewindTarget" | "setEditTarget" | "editTarget" | "setTryAgainTarget"
    | "tryAgainTarget" | "setGlobalSearch" | "globalSearch" | "setBrowserSession" | "addProject" | "setAddProject"
    | "intoProject" | "setIntoProject" | "showCrew" | "setShowCrew" | "closeSecretPrompt"
  > &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId" | "selectedThreadId"> &
  Pick<
    ReturnType<typeof useWorkspaceData>,
    "sys" | "profiles" | "activeProfileId" | "clusterDevices" | "threadStateCacheRef" | "answers" | "editProject"
  > &
  Pick<ReturnType<typeof useFetching>, "select"> &
  Pick<ReturnType<typeof useLayout>, "resetLayout"> &
  Pick<ReturnType<typeof useSidePanel>, "insertIntoComposer" | "openPanel"> &
  Pick<ReturnType<typeof useShownThread>, "activeState" | "activeThread"> &
  Pick<ReturnType<typeof useRoute>, "providerId" | "model" | "effort" | "speed"> &
  Pick<ReturnType<typeof useThreadActions>, "rewindCheckpoint" | "editFromHere"> &
  Pick<ReturnType<typeof useWorktree>, "bringBack"> &
  Pick<ReturnType<typeof useReading>, "handleSelectGlobalSearchHit"> &
  Pick<ReturnType<typeof useRouteSettings>, "chooseAgent" | "handleRouteChange"> &
  Pick<ReturnType<typeof useThemeAndZoom>, "theme" | "setTheme" | "zoom"> &
  Pick<ReturnType<typeof useZoomControls>, "setZoomLevel" | "adjustBrowserZoom"> &
  Pick<ReturnType<typeof useModels>, "modelsAskedAt"> &
  Pick<ReturnType<typeof useRefresh>, "refreshAll" | "refreshNow"> &
  Pick<ReturnType<typeof useLiveWork>, "signInPage"> &
  Pick<ReturnType<typeof useNavigation>, "openProject" | "openById" | "handleSelectLane"> &
  Pick<ReturnType<typeof useArena>, "arenaMatrix" | "arenaLoading" | "loadArena" | "handleCompare"> &
  Pick<ReturnType<typeof useSend>, "runDirectMessage" | "askAgent"> &
  Pick<ReturnType<typeof useProjectWork>, "syncingDrive" | "handleSyncDrive"> &
  Pick<ReturnType<typeof useViewData>, "projectChoices" | "modelCatalog"> &
  Pick<ReturnType<typeof useSidebarHandlers>, "leaveNav"> &
  Pick<ReturnType<typeof useRowHandlers>, "promptOf"> &
  {
  crewForm: import("../crew/crew").CrewFormStart | null;
  shownAgent: string | null;
}) {
  const [loopProject, setLoopProject] = useState<LoopTarget | null>(null);
  useEffect(() => {
    const open = (event: Event) => setLoopProject((event as CustomEvent<LoopTarget>).detail);
    window.addEventListener("nb-open-loops", open);
    return () => window.removeEventListener("nb-open-loops", open);
  }, []);
  const board = projectChoices.find((p) => p.id === loopProject?.projectId);
  return (
    <>
      <ErrorBoundary scope="modal" label="Search" resetKey={globalSearch ?? "closed"} onDismiss={() => setGlobalSearch(null)}>
      {globalSearch !== null && (
        <GlobalSearchModal
          initialQuery={globalSearch}
          currentProjectId={activeState?.project.id ?? null}
          currentProjectTitle={activeState?.project.title ?? null}
          onSelectHit={handleSelectGlobalSearchHit}
          onClose={() => setGlobalSearch(null)}
        />
      )}
      </ErrorBoundary>

      {/* NATIVE MAC KEYCHAIN SIGN-IN CHECKPOINT SHEET & ON-DEMAND LAZY MODALS */}
      {rewindTarget && (
        <RewindDialog
          checkpoint={rewindTarget}
          onConfirm={(mode) => rewindCheckpoint(rewindTarget, mode)}
          onClose={() => setRewindTarget(null)}
        />
      )}
      {editTarget && activeThread && (
        <EditFromHere
          threadId={activeThread.id}
          message={editTarget}
          onConfirm={(files) => editFromHere(activeThread, editTarget, files)}
          onClose={() => setEditTarget(null)}
        />
      )}
      {tryAgainTarget && activeThread && (
        <TryAgain
          current={{ provider_id: providerId, model, effort }}
          currentSpeed={speed}
          catalog={modelCatalog}
          onRun={async (route, speed) => {
            const prompt = promptOf(tryAgainTarget);
            // The reply starts with the speed its thread has then.
            if (!prompt || !(await handleRouteChange(route.provider_id, route.model, route.effort, speed))) return;
            void runDirectMessage(activeThread.project_id, activeThread.id, prompt, route);
          }}
          onClose={() => setTryAgainTarget(null)}
        />
      )}
      <SelectionBar canAsk={Boolean(activeThread)} />
      <ErrorBoundary
        scope="modal"
        label="This window"
        resetKey={[showSettings, showOnboarding, showWhatsNew, showOrganizer, showTelemetry, addProject, showAutomations, showShortcuts, showCrew, compareRequest, iconPickerProject, activeSignIn, activeSecretPrompt].map(Boolean).join()}
        onDismiss={() => {
          setShowSettings(false);
          setShowOnboarding(false);
          setShowWhatsNew(false);
          setShowOrganizer(false);
          setShowTelemetry(false);
          setAddProject(null);
          setShowAutomations(false);
          setShowShortcuts(false);
          setShowCrew(false);
          setCompareRequest(null);
          setIconPickerProject(null);
          setActiveSignIn(null);
          if (activeSecretPrompt) closeSecretPrompt(activeSecretPrompt.id);
        }}
      >
      <Suspense fallback={null}>
      {signInPage && (
        <SignInSheet
          // What was typed for one site is gone when the page moves on to another.
          key={`${signInPage.session_id} ${signInPage.url.split("/")[2]}`}
          checkpoint={signInPage}
          onShowPage={(id) => {
            setBrowserSession(id);
            openPanel("browser");
          }}
          onSignedIn={refreshNow}
          onNotify={notify}
          onClose={() => setActiveSignIn(null)}
        />
      )}

      {!EMBEDDED && <DeviceRequest />}
      {activeSecretPrompt && (
        <KeychainPromptSheet
          key={activeSecretPrompt.id}
          prompt={activeSecretPrompt}
          onNotify={notify}
          onClose={() => closeSecretPrompt(activeSecretPrompt.id)}
        />
      )}
      </Suspense>
      {/* Agents open the two above. While one loads, a window the user is working in has to stay. */}
      <Suspense fallback={null}>

      {/* TELEMETRY & CLUSTER DEVICES POPOVER */}
      {showTelemetry && sys && (
        <TelemetryPopover
          sys={sys}
          syncingDrive={syncingDrive}
          onSyncDrive={() => void handleSyncDrive().catch((e) => notify(errorText(e)))}
          onRefresh={() => void refreshAll()}
          onOpenTailscale={() => openSettingsTab("tailscale")}
          onOpenProviders={() => openSettingsTab("providers")}
          onOpenUsage={() => openSettingsTab("usage")}
          onClose={() => setShowTelemetry(false)}
        />
      )}

      {showOnboarding && (
        <OnboardingWizard
          theme={theme}
          onSelectTheme={setTheme}
          onImported={refreshNow}
          onOpenProviders={(preset) => {
            setShowOnboarding(false);
            setSetupAfterSettings(true);
            openSettingsTab("providers", undefined, preset);
          }}
          onStart={async (projectId, firstMessage) => {
            await refreshAll();
            // First the message, so that a project with threads opens at the page it waits on.
            insertIntoComposer(firstMessage, `proj:${projectId}`);
            openProject(projectId);
          }}
          onNotify={notify}
          onComplete={() => {
            setShowOnboarding(false);
            // An agent that was set up here has models now.
            modelsAskedAt.current.clear();
            void refreshNow();
          }}
        />
      )}

      {/* CANONICAL WORKSPACE & CLUSTER ORGANIZER (MOAT) */}
      {showOrganizer && (
        <WorkspaceOrganizer
          machines={clusterDevices}
          onChanged={refreshNow}
          onNotify={notify}
          onClose={() => setShowOrganizer(false)}
        />
      )}

      {/* PROJECT / APP ICON PICKER MODAL */}
      {iconPickerProject && (
        <ProjectIconModal
          project={iconPickerProject}
          onClose={() => setIconPickerProject(null)}
          onNotify={notify}
          onUpdated={(pid, nextIconPath) => {
            answers.outdate("workspace");
            editProject(pid, { icon_path: nextIconPath });
            void refreshNow();
          }}
        />
      )}

      {/* FULL-CONTROL SETTINGS CENTER (APPEARANCE · CONNECTORS · IMPORT & SYNC · PROVIDERS · LOCAL LLMS · HARNESS · TAILSCALE · PRIVACY) */}
      {showSettings && (
        <SettingsModal
          theme={theme}
          onSelectTheme={setTheme}
          zoom={zoom}
          onAdjustZoom={(delta) => adjustBrowserZoom(delta)}
          onSetZoom={(factor) => setZoomLevel(factor)}
          onResetLayout={resetLayout}
          initialSection={settingsTab}
          initialSetting={settingToShow}
          usageThread={usageThread}
          projectId={selectedProjectId}
          skillsSlot={<Suspense fallback={PANEL_LOADING}><SkillsSection onNotify={notify} /></Suspense>}
          routerSlot={
            <Suspense fallback={PANEL_LOADING}>
              <PrivateRouter />
            </Suspense>
          }
          remoteSlot={
            <Suspense fallback={PANEL_LOADING}>
              <RemoteAccess
                onConnectComputer={() => {
                  setShowSettings(false);
                  setShowConnect(true);
                }}
              />
            </Suspense>
          }
          projects={projectChoices}
          updates={updates}
          onUpdatesChanged={(next) => {
            setUpdates(next);
            setNoticeDismissedLocal(false);
          }}
          onOpenWhatsNew={(incoming) => {
            setWhatsNewIncoming(Boolean(incoming));
            setShowWhatsNew(true);
          }}
          onReplayOnboarding={() => {
            setShowSettings(false);
            setShowOnboarding(true);
          }}
          onChanged={() => {
            modelsAskedAt.current.clear();
            return refreshNow();
          }}
          onNotify={notify}
          onClose={() => {
            setShowSettings(false);
            setShowOnboarding(setupAfterSettings);
            setSetupAfterSettings(false);
          }}
        />
      )}

      {shownAgent !== null && (
        <AgentsDialog
          shown={shownAgent}
          onChanged={() => {
            modelsAskedAt.current.clear();
            void refreshNow();
          }}
          onUse={chooseAgent}
        />
      )}

      {showConnect && (
        <TailscaleConnectModal onClose={() => setShowConnect(false)} />
      )}

      {showCrew && (
        <CrewRoster projectId={selectedProjectId} onAsk={(member) => leaveNav(() => askAgent(member))} onClose={() => setShowCrew(false)} />
      )}

      {crewForm && (
        <CrewForm
          start={crewForm}
          threadId={selectedThreadId}
          project={activeState && activeState.project.id !== NO_PROJECT ? { id: activeState.project.id, title: projectName(activeState.project.title) } : null}
          catalog={modelCatalog}
          onNotify={(message) => notify(message, { tone: "success" })}
          onClose={() => showCrewForm(null)}
          onTried={() => setShowCrew(false)}
        />
      )}

      {board && (
        <Suspense fallback={PANEL_LOADING}>
          <LoopsPanel key={loopProject?.loopId ?? board.id} initialId={loopProject?.loopId} projectId={board.id} projectName={board.title} sourceThreadId={activeThread?.id} onOpenSource={(id) => {
            setLoopProject(null);
            openById(id);
          }} onOpenLane={handleSelectLane} onClose={() => setLoopProject(null)} />
        </Suspense>
      )}
      {showAutomations && (
        <AutomationsPanel
          projects={projectChoices}
          projectId={selectedProjectId}
          catalog={modelCatalog}
          onOpenThread={(tid) => {
            setShowAutomations(false);
            openById(tid);
          }}
          onNotify={notify}
          onClose={() => setShowAutomations(false)}
        />
      )}
      {compareRequest && (
        <CompareModelsDialog
          prompt={compareRequest.text}
          current={{ provider_id: providerId, model, effort }}
          catalog={modelCatalog}
          onRun={handleCompare}
          onClose={() => setCompareRequest(null)}
        />
      )}
      {activeArenaId && arenaMatrix && (
        <CompareArena
          arena={arenaMatrix}
          loading={arenaLoading}
          onRefresh={() => void loadArena(activeArenaId)}
          onRunCheck={async (verifyCmd, threadId, digest) => {
            await api.runArenaCheck(activeArenaId, verifyCmd, threadId, digest);
            await loadArena(activeArenaId, true);
          }}
          onPickWinner={async (req) => {
            // Also when it is refused: where a winner goes can have changed.
            const res = await orLose((anyway) => api.pickArenaWinner(activeArenaId, { ...req, anyway })).finally(() => loadArena(activeArenaId, true));
            await refreshAll();
            if (res.discarded.length) {
              notify("The other copies are deleted", {
                actionLabel: "Undo",
                onAction: () => void bringBack(res.discarded),
                durationMs: 20_000,
              });
            }
            if (res.left_over.length) notify(`Some copies could not be deleted. ${res.left_over.join(" ")}`, { tone: "warning", durationMs: 9000 });
            return res;
          }}
          onOpenThread={(tid) => {
            setActiveArenaId(null);
            openById(tid);
          }}
          onClose={() => setActiveArenaId(null)}
        />
      )}
      <LoseAnyway />
      {showShortcuts && (
        <ShortcutSheet
          onClose={() => setShowShortcuts(false)}
          onChange={() => {
            setShowShortcuts(false);
            openSettingsTab("shortcuts");
          }}
        />
      )}

      {/* CREATE NEW / OPEN EXISTING PROJECT MODAL (Mac + Cluster PCs + Profiles + Git Init!) */}
      {addProject && (
        <CreateProjectModal
          initialMode={addProject}
          thread={intoProject}
          profiles={profiles}
          activeProfileId={activeProfileId}
          onCreated={async (proj) => {
            if (intoProject) {
              const { left } = await api.intoProject(intoProject.id, proj.id);
              if (left.length) notify(`${proj.title} already had ${left.join(", ")}. The thread's own copy stays in ${intoProject.worktree_path}`, { tone: "warning" });
              threadStateCacheRef.current.delete(intoProject.id);
              select(proj.id, intoProject.id);
            } else {
              openProject(proj.id);
            }
            await refreshAll();
          }}
          onNotify={notify}
          onClose={() => {
            setAddProject(null);
            setIntoProject(null);
          }}
        />
      )}

      {/* WHAT'S NEW / FEATURE CHANGE BADGE POPUP */}
      {showWhatsNew && updates && (
        <WhatsNewModal
          updates={updates}
          initialIncoming={whatsNewIncoming}
          installingApp={installingAppUpdate}
          onInstallApp={async () => {
            setInstallingAppUpdate(true);
            try {
              setUpdates(await installAppUpdate((started) => notify(started.message)));
            } catch (e) {
              notify(`The update did not work: ${errorText(e)}`, { tone: "danger" });
            } finally {
              setInstallingAppUpdate(false);
            }
          }}
          onOpenSection={(sec) => openSettingsTab(sec)}
          onAcknowledge={(ver) => {
            void api
              .ackWhatsNew(ver)
              .then((r) => setUpdates(r.summary))
              .catch(() => {});
          }}
          onClose={() => setShowWhatsNew(false)}
        />
      )}
      </Suspense>
      </ErrorBoundary>
    </>
  );
}
