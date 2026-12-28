import { lazy } from "react";

/** Keeps the page marked as loading while a side panel's code arrives. */
export const PANEL_LOADING = <p data-nb-loading="true" className="px-2 py-2 text-[12px] text-[var(--fg-muted)]">Loading…</p>;

export const QuickOpen = lazy(() => import("../files/QuickOpen").then((m) => ({ default: m.QuickOpen })));

export const FileLinkMenu = lazy(() => import("../files/FileLinkMenu").then((m) => ({ default: m.FileLinkMenu })));

export const FileWindow = lazy(() =>
  import("../files/FileWindow").then((m) => ({ default: m.FileWindow })),
);

// Code-split heavy on-demand drawers & modals (keeps startup bundle fast & lean!)
export const AutomationsPanel = lazy(() => import("../components/AutomationsPanel").then((m) => ({ default: m.AutomationsPanel })));

export const BoatPanel = lazy(() => import("../components/BoatPanel").then((m) => ({ default: m.BoatPanel })));

export const CodemapView = lazy(() => import("../components/CodemapView").then((m) => ({ default: m.CodemapView })));

export const ControlPane = lazy(() => import("../components/ControlPane").then((m) => ({ default: m.ControlPane })));

export const CompareModelsDialog = lazy(() =>
  import("../components/CompareModelsDialog").then((m) => ({ default: m.CompareModelsDialog })),
);

export const CompareArena = lazy(() =>
  import("../components/CompareArena").then((m) => ({ default: m.CompareArena })),
);

export const CreateProjectModal = lazy(() => import("../components/CreateProjectModal").then((m) => ({ default: m.CreateProjectModal })));

export const DiffInspector = lazy(() => import("../components/DiffInspector").then((m) => ({ default: m.DiffInspector })));

export const FilesPanel = lazy(() => import("../components/FilesPanel").then((m) => ({ default: m.FilesPanel })));

export const HarnessPanel = lazy(() => import("../components/HarnessPanel").then((m) => ({ default: m.HarnessPanel })));

export const MemoryRulesPanel = lazy(() => import("../components/MemoryRulesPanel").then((m) => ({ default: m.MemoryRulesPanel })));

export const KeychainPromptSheet = lazy(() =>
  import("../components/KeychainPromptSheet").then((m) => ({ default: m.KeychainPromptSheet })),
);

export const OnboardingWizard = lazy(() => import("../components/OnboardingWizard").then((m) => ({ default: m.OnboardingWizard })));

export const SkillsSection = lazy(() => import("../skills/SkillsSection").then((m) => ({ default: m.SkillsSection })));

export const PrivateRouter = lazy(() => import("../components/NBRouterSettingsSection").then((m) => ({ default: m.PrivateRouter })));

export const RemoteAccess = lazy(() => import("../components/NBRouterSettingsSection").then((m) => ({ default: m.RemoteAccess })));

export const TailscaleConnectModal = lazy(() => import("../components/TailscaleConnectModal").then((m) => ({ default: m.TailscaleConnectModal })));

export const JiraDialog = lazy(() => import("../jira/JiraDialog").then((m) => ({ default: m.JiraDialog })));

export const PastConversations = lazy(() => import("../components/PastConversations").then((m) => ({ default: m.PastConversations })));

export const PullRequestList = lazy(() => import("../pulls/PullRequestList").then((m) => ({ default: m.PullRequestList })));

export const PullRequestPanel = lazy(() => import("../pulls/PullRequestPanel").then((m) => ({ default: m.PullRequestPanel })));

export const SettingsModal = lazy(() => import("../components/SettingsModal").then((m) => ({ default: m.SettingsModal })));

export const SignInSheet = lazy(() => import("../components/SignInSheet").then((m) => ({ default: m.SignInSheet })));

export const TeamPanel = lazy(() => import("../components/TeamPanel").then((m) => ({ default: m.TeamPanel })));

export const TelemetryPopover = lazy(() => import("../components/TelemetryPopover").then((m) => ({ default: m.TelemetryPopover })));

export const TerminalPane = lazy(() => import("../components/TerminalPane").then((m) => ({ default: m.TerminalPane })));

export const WhatsNewModal = lazy(() => import("../components/WhatsNewModal").then((m) => ({ default: m.WhatsNewModal })));

export const CrewRoster = lazy(() => import("../crew/CrewRoster").then((m) => ({ default: m.CrewRoster })));

export const CrewForm = lazy(() => import("../crew/CrewForm").then((m) => ({ default: m.CrewForm })));

export const AgentsDialog = lazy(() => import("../components/AgentsDialog").then((m) => ({ default: m.AgentsDialog })));

export const WorkspaceOrganizer = lazy(() => import("../components/WorkspaceOrganizer").then((m) => ({ default: m.WorkspaceOrganizer })));
