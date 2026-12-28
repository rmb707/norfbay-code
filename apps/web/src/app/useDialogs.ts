import { useRef, useState } from "react";
import type { BrowserTask } from "../components/BrowserPane";
import type { NewProjectMode } from "../components/CreateProjectModal";
import type { SettingsSection } from "../components/SettingsModal";
import type { ListTab } from "../pulls/pulls";
import type { TurnCheckpoint, Project, SecretPromptRequest, Thread, TimelineItem, UpdatesSummaryPayload } from "../types";
import { LINK } from "./shell";

/** Which window, sheet or picker lies over the app, and what it is about. */
export function useDialogs() {
  /** The page whose sign-in is open, by its session. */
  const [activeSignIn, setActiveSignIn] = useState<string | null>(null);
  /** Questions of pages that were shown once, so they don't open by themselves again. */
  const shownAsks = useRef(new Set<string>());
  const [activeSecretPrompt, setActiveSecretPrompt] = useState<SecretPromptRequest | null>(null);
  /** Answered or put off, so they don't open by themselves again. */
  const closedSecretPrompts = useRef(new Set<string>());
  const [showTelemetry, setShowTelemetry] = useState(false);
  const [showCmdK, setShowCmdK] = useState(false);
  const [showOrganizer, setShowOrganizer] = useState(false);
  const [showShortcuts, setShowShortcuts] = useState(false);
  const [showAutomations, setShowAutomations] = useState(false);
  const [compareRequest, setCompareRequest] = useState<{ text: string; onSent: () => void } | null>(null);
  const [activeArenaId, setActiveArenaId] = useState<string | null>(null);
  const activeArenaIdRef = useRef<string | null>(null);
  activeArenaIdRef.current = activeArenaId;
  const [showOnboarding, setShowOnboarding] = useState(false);
  /** Setup sent the user to Settings for an API key, so it comes back when they close Settings. */
  const [setupAfterSettings, setSetupAfterSettings] = useState(false);
  const [showSettings, setShowSettings] = useState(LINK.settings !== null);
  const [showConnect, setShowConnect] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsSection>(LINK.settings ?? "appearance");
  const [usageThread, setUsageThread] = useState<{ id: string; title: string }>();
  const [settingToShow, setSettingToShow] = useState<string>();
  const [iconPickerProject, setIconPickerProject] = useState<Project | null>(null);
  const [updates, setUpdates] = useState<UpdatesSummaryPayload | null>(null);
  const [showWhatsNew, setShowWhatsNew] = useState(false);
  const [whatsNewIncoming, setWhatsNewIncoming] = useState(false);
  const [installingAppUpdate, setInstallingAppUpdate] = useState(false);
  const [noticeDismissedLocal, setNoticeDismissedLocal] = useState(false);

  const openSettingsTab = (tab: SettingsSection = "appearance", thread?: Thread, setting?: string) => {
    setSettingsTab(tab);
    setUsageThread(thread);
    setSettingToShow(setting);
    setShowSettings(true);
  };

  const [worktreeToDiscard, setWorktreeToDiscard] = useState<Thread | null>(null);
  const [rewindTarget, setRewindTarget] = useState<TurnCheckpoint | null>(null);
  const [editTarget, setEditTarget] = useState<TimelineItem | null>(null);
  /** The reply to get again from another model. */
  const [tryAgainTarget, setTryAgainTarget] = useState<string | null>(null);
  /** What the message search starts with, or null while it is closed. */
  const [globalSearch, setGlobalSearch] = useState<string | null>(null);
  const [browserInitialUrl, setBrowserInitialUrl] = useState<string | null>(null);
  const [browserSession, setBrowserSession] = useState<string | null>(null);
  const [browserTask, setBrowserTask] = useState<BrowserTask | null>(null);
  const [showQuickOpen, setShowQuickOpen] = useState(false);

  // Modals
  /** How the dialog for adding a project starts, or null while it is closed. */
  const [addProject, setAddProject] = useState<NewProjectMode | null>(null);
  /** The thread without a project that the dialog makes one for. */
  const [intoProject, setIntoProject] = useState<Thread | null>(null);
  const [showCrew, setShowCrew] = useState(false);

  /** The project whose pull requests and issues are listed. */
  const [pullListOf, setPullListOf] = useState<{ projectId: string; tab: ListTab } | null>(null);
  /** Jira is open, for this project or only for the account. */
  const [jiraOf, setJiraOf] = useState<string | null>(null);
  /** The project whose earlier conversations with agents are listed. */
  const [pastOf, setPastOf] = useState<string | null>(null);

  /** Closes this request only. The next one may have opened while this one was being saved. */
  const closeSecretPrompt = (id: string) => {
    closedSecretPrompts.current.add(id);
    setActiveSecretPrompt((cur) => (cur?.id === id ? null : cur));
  };

  const turnIntoProject = (thread: Thread) => {
    setIntoProject(thread);
    setAddProject("create");
  };

  return {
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
  };
}
