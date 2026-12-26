import { Check, ChevronDown, ExternalLink, Hash, KeyRound, Loader2, Lock, Plus, Radio, RefreshCw, Send, ShieldAlert, Sparkles, Terminal, User } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { errorText } from "../api";
import { PublicAddress } from "../automations/PublicAddress";
import { forgetIssues } from "../composer/mentions";
import {
  integrations,
  type GitHubDeviceLoginState,
  type GitHubStatus,
  type GitLabStatus,
  type LinearStatus,
  type LinearTeamSummary,
  type SlackDirectoryChannel,
  type SlackDirectoryUser,
  type SlackStatus,
} from "../integrations";
import { jira, type JiraAccount } from "../jira/jira";
import { problemOf } from "../pulls/pulls";
import type { McpConnectorCard } from "../types";
import { ConnectorIcon } from "./ConnectorIcons";
import { CopyButton } from "./CopyButton";
import { ConfirmButton, FIELD, PRIMARY, SECONDARY } from "./SettingsRows";
import { Switch } from "./Switch";

const KEPT = "Leave empty to keep the saved one.";
const JIRA_TOKENS = "https://id.atlassian.com/manage-profile/security/api-tokens";
const LINEAR_KEYS = "https://linear.app/settings/api";
const SLACK_APPS = "https://api.slack.com/apps?new_app=1";

export type BuiltInId = "github" | "gitlab" | "linear" | "jira" | "slack";

export const BUILT_IN_IDS = new Set<string>(["github", "gitlab", "linear", "jira", "slack"]);
/** MCP connector IDs whose auth & tools are unified natively inside Built-in cards above. */
export const UNIFIED_MCP_IDS = new Set<string>(["github", "gitlab", "linear"]);

const BUILT_IN_META: Record<BuiltInId, { title: string; category: string; keywords: string }> = {
  github: { title: "GitHub", category: "Developer", keywords: "github pull requests pr issues gh git code host" },
  gitlab: { title: "GitLab", category: "Developer", keywords: "gitlab merge requests mr issues self-hosted code host glab" },
  linear: { title: "Linear", category: "Work", keywords: "linear issues tickets cycles teams" },
  jira: { title: "Jira", category: "Work", keywords: "jira atlassian issues tickets sprint" },
  slack: { title: "Slack", category: "Work", keywords: "slack chat bot mentions channels dm webhook socket mode" },
};

type Feedback = { ok: boolean; text: string } | null;

function parseAllowlist(raw: string): string[] {
  return raw
    .split(/[\s,]+/)
    .map((entry) => entry.trim())
    .filter(Boolean);
}

function toggleInList(raw: string, id: string): string {
  const current = parseAllowlist(raw);
  const next = current.includes(id) ? current.filter((x) => x !== id) : [...current, id];
  return next.join("\n");
}

function buildSlackManifest(mode: "socket" | "webhook", webhookUrl: string): string {
  const isSocket = mode === "socket";
  return JSON.stringify(
    {
      display_information: {
        name: "NB Code",
        description: "Start coding threads from Slack mentions and DMs.",
      },
      features: {
        bot_user: { display_name: "NB Code", always_online: isSocket },
      },
      oauth_config: {
        scopes: {
          bot: [
            "app_mentions:read",
            "chat:write",
            "im:history",
            "users:read",
            "channels:read",
            "channels:history",
            "groups:read",
            "groups:history",
          ],
        },
      },
      settings: {
        event_subscriptions: {
          ...(isSocket ? {} : { request_url: webhookUrl }),
          bot_events: ["app_mention", "message.im"],
        },
        org_deploy_enabled: false,
        socket_mode_enabled: isSocket,
      },
    },
    null,
    2,
  );
}

function StatusDot({ connected, enabled, detail }: { connected: boolean; enabled: boolean; detail?: string | null }) {
  const label = !connected ? "Not connected" : enabled ? "Connected" : "Disabled";
  const color = !connected ? "var(--fg-subtle)" : enabled ? "var(--success)" : "var(--warning)";
  const text = !connected ? "Not connected" : enabled ? (detail ? `Connected · ${detail}` : "Connected") : "Disabled";
  return (
    <span
      data-integration-status={label}
      className="flex shrink-0 items-center gap-1.5 text-[11px] tabular-nums text-[var(--fg-muted)]"
    >
      <span className="size-1.5 rounded-full" style={{ background: color }} />
      <span className="max-w-[14rem] truncate">{text}</span>
    </span>
  );
}

function CapabilityPills({ items }: { items: string[] }) {
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {items.map((item) => (
        <span
          key={item}
          className="rounded-md bg-[var(--surface-active)] px-1.5 py-0.5 text-[11px] text-[var(--fg-muted)]"
        >
          {item}
        </span>
      ))}
    </div>
  );
}

function CardFeedback({ feedback }: { feedback: Feedback }) {
  if (!feedback) return null;
  return (
    <p
      role={feedback.ok ? "status" : "alert"}
      className={`break-words rounded-lg border px-2.5 py-2 text-[11.5px] ${
        feedback.ok
          ? "border-[var(--success)]/35 bg-[var(--success)]/10 text-[var(--fg)]"
          : "border-[var(--danger)]/40 bg-[var(--danger)]/10 text-[var(--danger)]"
      }`}
    >
      {feedback.text}
    </p>
  );
}

function FieldLabel({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="block min-w-0 space-y-1">
      <span className="block text-[11.5px] font-medium text-[var(--fg)]">{label}</span>
      {children}
      {hint && <span className="block text-[10.5px] leading-snug text-[var(--fg-subtle)]">{hint}</span>}
    </label>
  );
}

const INPUT = `${FIELD} w-full touch:min-h-11`;
const TEXTAREA =
  "min-h-[68px] w-full min-w-0 resize-y rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 py-2 font-mono text-[11.5px] text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] touch:min-h-11";
const BTN_PRIMARY = `${PRIMARY} inline-flex items-center justify-center gap-1.5 text-[11.5px] touch:min-h-11 touch:min-w-11`;
const BTN_SECONDARY = `${SECONDARY} inline-flex items-center justify-center gap-1.5 touch:min-h-11 touch:min-w-11`;

function IntegrationRow({
  id,
  title,
  description,
  connected,
  enabled,
  detail,
  open,
  onToggleOpen,
  switchLabel,
  onToggleSwitch,
  switchDisabled,
  hideSwitch,
  children,
}: {
  id: BuiltInId;
  title: string;
  description: string;
  connected: boolean;
  enabled: boolean;
  detail?: string | null;
  open: boolean;
  onToggleOpen: () => void;
  switchLabel?: string;
  onToggleSwitch?: (next: boolean) => void;
  switchDisabled?: boolean;
  hideSwitch?: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLElement>(null);
  useEffect(() => {
    if (open) requestAnimationFrame(() => ref.current?.scrollIntoView({ behavior: "instant", block: "nearest" }));
  }, [open]);

  return (
    <article ref={ref} data-integration-card={id} data-setting={title} className="min-w-0">
      <div
        className={`flex items-center gap-3 pr-3 transition-colors hover:bg-[var(--surface-hover)] ${
          open ? "bg-[var(--surface-hover)]" : ""
        }`}
      >
        <button
          type="button"
          aria-expanded={open}
          onClick={onToggleOpen}
          className="flex min-w-0 flex-1 items-center gap-3 py-2.5 pl-3 text-left"
        >
          <span className={connected && enabled ? "" : "opacity-75"}>
            <ConnectorIcon name={id} displayName={title} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block truncate text-[13px] font-medium text-[var(--fg)]">{title}</span>
            <span className="block text-[11.5px] leading-[1.4] text-[var(--fg-muted)] sm:truncate">{description}</span>
          </span>
          <StatusDot connected={connected} enabled={enabled} detail={detail} />
          <ChevronDown
            size={14}
            className={`shrink-0 text-[var(--fg-subtle)] motion-safe:transition-transform ${open ? "rotate-180" : ""}`}
          />
        </button>
        {!hideSwitch && switchLabel && onToggleSwitch ? (
          <Switch label={switchLabel} value={enabled} disabled={switchDisabled} onChange={onToggleSwitch} />
        ) : (
          <span aria-hidden="true" className="w-8 shrink-0" />
        )}
      </div>
      {open && (
        <div className="nb-reveal space-y-3 border-t border-[var(--border)] bg-[var(--bg)]/40 p-3.5 text-xs text-[var(--fg-muted)]">
          {children}
        </div>
      )}
    </article>
  );
}

/** Shows the linked MCP tool status and per-project toggle right inside a unified Built-in integration card. */
function UnifiedMcpToolsStrip({
  card,
  inProject,
  busy,
  onTest,
}: {
  card?: McpConnectorCard;
  inProject?: { on: boolean; set: (on: boolean) => void };
  busy?: boolean;
  onTest?: () => void;
}) {
  if (!card) return null;
  return (
    <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 p-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-[11.5px] text-[var(--fg)]">
          <Sparkles className="h-3.5 w-3.5 text-[var(--accent)]" aria-hidden="true" />
          <span className="font-medium">Agent tools</span>
          {card.cached_tool_count > 0 && (
            <span className="rounded-md bg-[var(--surface-active)] px-1.5 py-0.5 text-[10.5px] tabular-nums text-[var(--fg-muted)]">
              {card.cached_tool_count} {card.cached_tool_count === 1 ? "tool" : "tools"}
            </span>
          )}
        </div>
        {onTest && (
          <button type="button" disabled={busy} onClick={onTest} className={BTN_SECONDARY}>
            Refresh tools
          </button>
        )}
      </div>
      {inProject && card.enabled && (
        <div data-connector-in-project={card.name} className="flex items-center justify-between gap-3 pt-1">
          <span className="text-[11px] text-[var(--fg-muted)]">Use {card.display_name} tools in this project</span>
          <Switch label={`Use ${card.display_name} in this project`} value={inProject.on} disabled={busy} onChange={inProject.set} />
        </div>
      )}
      {card.cached_tools.length > 0 && (
        <div className="flex max-h-24 flex-wrap gap-1 overflow-y-auto pt-0.5">
          {card.cached_tools.slice(0, 24).map((tool) => (
            <code key={tool} className="rounded bg-[var(--surface-active)] px-1.5 py-0.5 text-[10.5px] text-[var(--fg-muted)]">
              {tool}
            </code>
          ))}
          {card.cached_tools.length > 24 && (
            <span className="px-1 text-[10.5px] text-[var(--fg-subtle)]">+{card.cached_tools.length - 24} more</span>
          )}
        </div>
      )}
    </div>
  );
}

export interface BuiltInIntegrationsProps {
  projects: Array<{ id: string; title: string }>;
  query?: string;
  category?: string;
  initialFocus?: string | null;
  focusHost?: string | null;
  mcpCards?: McpConnectorCard[];
  leftOut?: string[] | null;
  projectId?: string | null;
  onStartOAuth?: (serviceId: "linear" | "gitlab") => Promise<void>;
  onTestMcp?: (card: McpConnectorCard) => Promise<void>;
  onToggleProjectMcp?: (name: string, on: boolean) => Promise<void>;
  onRefreshMcp?: () => Promise<void>;
  onBuiltInCountChange?: (connectedCount: number) => void;
}

/** Native built-in integrations (GitHub, GitLab, Linear, Jira, Slack), unified with NB Code's MCP connectors. */
export function IntegrationsSettings({
  projects,
  query = "",
  category = "All",
  initialFocus = null,
  focusHost = null,
  mcpCards = [],
  leftOut = null,
  projectId = null,
  onStartOAuth,
  onTestMcp,
  onToggleProjectMcp,
  onRefreshMcp,
  onBuiltInCountChange,
}: BuiltInIntegrationsProps) {
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<BuiltInId | null>(() => {
    const lower = initialFocus?.trim().toLowerCase();
    if (lower && BUILT_IN_IDS.has(lower)) return lower as BuiltInId;
    return null;
  });

  useEffect(() => {
    const lower = initialFocus?.trim().toLowerCase();
    if (lower && BUILT_IN_IDS.has(lower)) setExpanded(lower as BuiltInId);
  }, [initialFocus]);

  const [jiraAccount, setJiraAccount] = useState<JiraAccount | null>(null);

  // GitHub state
  const [github, setGithub] = useState<GitHubStatus>({
    host: "github.com",
    installed: true,
    signed_in: false,
    active_account: null,
    accounts: [],
    sign_in_command: "gh auth login",
    mcp_configured: false,
    mcp_enabled: false,
    mcp_connected: false,
    mcp_tool_count: 0,
  });
  const [githubBusy, setGithubBusy] = useState<"test" | "sync" | "login" | "switch" | null>(null);
  const [githubDevice, setGithubDevice] = useState<GitHubDeviceLoginState | null>(null);
  const [githubFeedback, setGithubFeedback] = useState<Feedback>(null);

  // GitLab state
  const [gitlab, setGitlab] = useState<GitLabStatus>({
    enabled: false,
    host: "gitlab.com",
    configured: false,
    auth_source: "none",
    viewer: null,
    glab_available: false,
    detected_hosts: [],
  });
  const [gitlabHost, setGitlabHost] = useState("gitlab.com");
  const [gitlabToken, setGitlabToken] = useState("");
  const [gitlabBusy, setGitlabBusy] = useState<"save" | "test" | "remove" | "oauth" | "glab" | null>(null);
  const [gitlabFeedback, setGitlabFeedback] = useState<Feedback>(null);

  useEffect(() => {
    if (focusHost && initialFocus?.toLowerCase() === "gitlab") {
      setGitlabHost(focusHost);
    }
  }, [focusHost, initialFocus]);

  // Linear state
  const [linear, setLinear] = useState<LinearStatus>({
    enabled: false,
    configured: false,
    auth_source: "none",
    default_team_id: null,
    project_teams: {},
    viewer: null,
  });
  const [linearKey, setLinearKey] = useState("");
  const [linearTeamId, setLinearTeamId] = useState("");
  const [linearProjectTeamId, setLinearProjectTeamId] = useState("");
  const [linearTeams, setLinearTeams] = useState<LinearTeamSummary[]>([]);
  const [linearBusy, setLinearBusy] = useState<"save" | "test" | "remove" | "oauth" | "create" | null>(null);
  const [linearFeedback, setLinearFeedback] = useState<Feedback>(null);
  const [creatingLinear, setCreatingLinear] = useState(false);
  const [newIssueTitle, setNewIssueTitle] = useState("");
  const [newIssueDesc, setNewIssueDesc] = useState("");

  // Slack state
  const [slack, setSlack] = useState<SlackStatus>({
    enabled: false,
    mode: "socket",
    allowed_users: [],
    allowed_channels: [],
    default_project_id: null,
    channel_projects: {},
    workspace: null,
    has_signing_secret: false,
    has_bot_token: false,
    has_app_token: false,
    socket_status: "disconnected",
    socket_error: null,
    webhook_path: "/api/webhooks/slack",
    port: "",
  });
  const [slackMode, setSlackMode] = useState<"socket" | "webhook">("socket");
  const [slackSecret, setSlackSecret] = useState("");
  const [slackToken, setSlackToken] = useState("");
  const [slackAppToken, setSlackAppToken] = useState("");
  const [slackUsers, setSlackUsers] = useState("");
  const [slackChannels, setSlackChannels] = useState("");
  const [slackProjectId, setSlackProjectId] = useState("");
  const [slackChannelProjects, setSlackChannelProjects] = useState<Record<string, string>>({});
  const [slackBusy, setSlackBusy] = useState<"save" | "test" | "remove" | "ping" | null>(null);
  const [slackFeedback, setSlackFeedback] = useState<Feedback>(null);
  const [slackDirUsers, setSlackDirUsers] = useState<SlackDirectoryUser[]>([]);
  const [slackDirChannels, setSlackDirChannels] = useState<SlackDirectoryChannel[]>([]);
  const [slackDirWarning, setSlackDirWarning] = useState<string | null>(null);
  const [slackDirLoading, setSlackDirLoading] = useState(false);
  const [slackManualOpen, setSlackManualOpen] = useState(false);

  const applyGitlab = (next: GitLabStatus) => {
    setGitlab(next);
    setGitlabHost(next.host || "gitlab.com");
  };

  const applyLinear = useCallback(
    (next: LinearStatus) => {
      setLinear(next);
      setLinearTeamId(next.default_team_id ?? "");
      setLinearProjectTeamId((projectId && next.project_teams?.[projectId]) || "");
    },
    [projectId],
  );

  const applySlack = (next: SlackStatus) => {
    setSlack(next);
    // Preserve webhook mode if already configured with signing secret and no app token, otherwise honor saved mode.
    const resolvedMode: "socket" | "webhook" =
      next.mode === "webhook" || (!next.mode && next.has_signing_secret && !next.has_app_token) ? "webhook" : "socket";
    setSlackMode(resolvedMode);
    setSlackUsers(next.allowed_users.join("\n"));
    setSlackChannels(next.allowed_channels.join("\n"));
    setSlackProjectId(next.default_project_id ?? "");
    setSlackChannelProjects(next.channel_projects ?? {});
  };

  const loadSlackDirectory = useCallback(async () => {
    setSlackDirLoading(true);
    try {
      const dir = await integrations.slack.directory();
      setSlackDirUsers(dir.users);
      setSlackDirChannels(dir.channels);
      setSlackDirWarning(dir.warning);
    } catch {
      // Directory is optional; manual IDs remain available.
    } finally {
      setSlackDirLoading(false);
    }
  }, []);

  const refreshIntegrations = useCallback(async () => {
    const [gh, gl, ln, sl, ji] = await Promise.all([
      integrations.github.status().catch(() => null),
      integrations.gitlab.status(),
      integrations.linear.status(),
      integrations.slack.status(),
      jira.account(),
    ]);
    if (gh) setGithub(gh);
    applyGitlab(gl);
    applyLinear(ln);
    applySlack(sl);
    setJiraAccount(ji.account);
    if (ln.configured) {
      integrations.linear
        .teams()
        .then((res) => setLinearTeams(res.teams))
        .catch(() => {});
    }
    if (sl.has_bot_token) {
      void loadSlackDirectory();
    }
  }, [applyLinear, loadSlackDirectory]);

  useEffect(() => {
    let active = true;
    setLoading(true);
    setLoadError(null);
    refreshIntegrations()
      .catch((err) => {
        if (active) setLoadError(errorText(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [refreshIntegrations]);

  // Report connected count up to the unified hub header.
  const slackConnected = slack.has_bot_token && (slackMode === "socket" ? Boolean(slack.has_app_token) : slack.has_signing_secret);
  useEffect(() => {
    if (!onBuiltInCountChange) return;
    const count =
      Number(github.signed_in) +
      Number(gitlab.configured && gitlab.enabled) +
      Number(linear.configured && linear.enabled) +
      Number(Boolean(jiraAccount?.enabled)) +
      Number(slackConnected && slack.enabled);
    onBuiltInCountChange(count);
  }, [github.signed_in, gitlab.configured, gitlab.enabled, linear.configured, linear.enabled, jiraAccount?.enabled, slackConnected, slack.enabled, onBuiltInCountChange]);

  // Poll GitHub Device Flow completion automatically while pending.
  useEffect(() => {
    if (githubDevice?.status !== "pending") return;
    const timer = window.setInterval(async () => {
      try {
        const next = await integrations.github.deviceLoginStatus();
        setGithubDevice(next);
        if (next.status === "completed") {
          window.clearInterval(timer);
          const fresh = await integrations.github.test();
          setGithub(fresh);
          setGithubFeedback({ ok: true, text: `Signed in to GitHub as @${fresh.active_account ?? "GitHub user"}.` });
        } else if (next.status === "failed") {
          window.clearInterval(timer);
          setGithubFeedback({ ok: false, text: next.message || "GitHub sign-in did not finish." });
        }
      } catch {
        // ignore transient poll error
      }
    }, 2000);
    return () => window.clearInterval(timer);
  }, [githubDevice?.status]);

  // Re-sync Linear / GitLab status if an OAuth sign-in just completed in ConnectorsPanel.
  const linearMcpCard = mcpCards.find((c) => c.id === "linear");
  const gitlabMcpCard = mcpCards.find((c) => c.id === "gitlab");
  const githubMcpCard = mcpCards.find((c) => c.id === "github");
  useEffect(() => {
    if (linearMcpCard?.keychain_connected && !linear.configured) {
      void integrations.linear.status().then(applyLinear).catch(() => {});
    }
  }, [linearMcpCard?.keychain_connected, linear.configured, applyLinear]);
  useEffect(() => {
    if (gitlabMcpCard?.keychain_connected && !gitlab.configured && gitlab.host === "gitlab.com") {
      void integrations.gitlab.status().then(applyGitlab).catch(() => {});
    }
  }, [gitlabMcpCard?.keychain_connected, gitlab.configured, gitlab.host]);

  const startGithubDeviceLogin = async () => {
    setGithubBusy("login");
    setGithubFeedback(null);
    try {
      const state = await integrations.github.deviceLoginStart();
      setGithubDevice(state);
    } catch (err) {
      setGithubFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGithubBusy(null);
    }
  };

  const switchGithubAccount = async (login: string) => {
    setGithubBusy("switch");
    setGithubFeedback(null);
    try {
      const next = await integrations.github.switchAccount(login);
      setGithub(next);
      setGithubFeedback({ ok: true, text: `Switched active GitHub account to @${next.active_account ?? login}.` });
    } catch (err) {
      setGithubFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGithubBusy(null);
    }
  };

  const testGithub = async () => {
    setGithubBusy("test");
    setGithubFeedback(null);
    try {
      const next = await integrations.github.test();
      setGithub(next);
      setGithubFeedback(
        next.signed_in
          ? { ok: true, text: `Signed in as @${next.active_account ?? "GitHub user"} via gh.` }
          : { ok: false, text: next.installed ? "Not signed in to GitHub yet." : "GitHub CLI (`gh`) is not installed." },
      );
    } catch (err) {
      setGithubFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGithubBusy(null);
    }
  };

  const syncGithubMcp = async () => {
    setGithubBusy("sync");
    setGithubFeedback(null);
    try {
      const next = await integrations.github.syncMcp();
      setGithub(next);
      await onRefreshMcp?.();
      setGithubFeedback({
        ok: next.ok || next.mcp_connected,
        text: next.mcp_tool_count
          ? `GitHub agent tools connected (${next.mcp_tool_count} tools ready).`
          : "Saved your GitHub sign-in for agent tools.",
      });
    } catch (err) {
      setGithubFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGithubBusy(null);
    }
  };

  const saveGitlab = async (override?: Partial<{ enabled: boolean }>) => {
    setGitlabBusy("save");
    setGitlabFeedback(null);
    try {
      const next = await integrations.gitlab.save({
        enabled: override?.enabled ?? (gitlab.enabled || (!gitlab.configured && gitlabToken.trim() !== "")),
        host: gitlabHost.trim() || "gitlab.com",
        ...(gitlabToken.trim() ? { token: gitlabToken.trim() } : {}),
      });
      applyGitlab(next);
      setGitlabToken("");
      setGitlabFeedback({ ok: true, text: "GitLab settings saved." });
    } catch (err) {
      setGitlabFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGitlabBusy(null);
    }
  };

  const importGlab = async () => {
    setGitlabBusy("glab");
    setGitlabFeedback(null);
    try {
      const next = await integrations.gitlab.importGlab(gitlabHost.trim() || undefined);
      applyGitlab(next);
      setGitlabFeedback({
        ok: true,
        text: next.viewer ? `Imported from glab CLI as @${next.viewer} on ${next.host}.` : `Imported GitLab sign-in from glab CLI.`,
      });
    } catch (err) {
      setGitlabFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGitlabBusy(null);
    }
  };

  const testGitlab = async () => {
    setGitlabBusy("test");
    setGitlabFeedback(null);
    try {
      const res = await integrations.gitlab.test({
        host: gitlabHost.trim() || undefined,
        ...(gitlabToken.trim() ? { token: gitlabToken.trim() } : {}),
      });
      if (res.ok) {
        setGitlab((prev) => ({ ...prev, host: res.host || prev.host, viewer: res.viewer ?? prev.viewer }));
        setGitlabFeedback({
          ok: true,
          text: res.viewer ? `Connected as @${res.viewer} on ${res.host}.` : `Connected to ${res.host}.`,
        });
      } else {
        setGitlabFeedback({ ok: false, text: "Could not verify the GitLab connection." });
      }
    } catch (err) {
      setGitlabFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGitlabBusy(null);
    }
  };

  const removeGitlab = async () => {
    setGitlabBusy("remove");
    setGitlabFeedback(null);
    try {
      applyGitlab(await integrations.gitlab.remove());
      setGitlabToken("");
      await onRefreshMcp?.();
      setGitlabFeedback({ ok: true, text: "GitLab disconnected." });
    } catch (err) {
      setGitlabFeedback({ ok: false, text: errorText(err) });
    } finally {
      setGitlabBusy(null);
    }
  };

  const saveLinear = async (override?: Partial<{ enabled: boolean }>) => {
    setLinearBusy("save");
    setLinearFeedback(null);
    try {
      const nextProjectTeams = { ...(linear.project_teams ?? {}) };
      if (projectId && projectId !== "no-project") {
        if (linearProjectTeamId) nextProjectTeams[projectId] = linearProjectTeamId;
        else delete nextProjectTeams[projectId];
      }
      const next = await integrations.linear.save({
        enabled: override?.enabled ?? (linear.enabled || (!linear.configured && linearKey.trim() !== "")),
        ...(linearKey.trim() ? { api_key: linearKey.trim() } : {}),
        default_team_id: linearTeamId || null,
        project_teams: nextProjectTeams,
      });
      applyLinear(next);
      setLinearKey("");
      forgetIssues();
      if (next.configured) {
        integrations.linear
          .teams()
          .then((res) => setLinearTeams(res.teams))
          .catch(() => {});
      }
      setLinearFeedback({ ok: true, text: "Linear settings saved." });
    } catch (err) {
      setLinearFeedback({ ok: false, text: errorText(err) });
    } finally {
      setLinearBusy(null);
    }
  };

  const createLinearIssue = async () => {
    if (!newIssueTitle.trim()) return;
    setLinearBusy("create");
    setLinearFeedback(null);
    try {
      const res = await integrations.linear.createIssue({
        title: newIssueTitle.trim(),
        description: newIssueDesc.trim() || undefined,
        team_id: linearProjectTeamId || linearTeamId || undefined,
        project_id: projectId && projectId !== "no-project" ? projectId : undefined,
      });
      setNewIssueTitle("");
      setNewIssueDesc("");
      setCreatingLinear(false);
      forgetIssues();
      setLinearFeedback({ ok: true, text: `Created ${res.issue.identifier}: ${res.issue.title}` });
    } catch (err) {
      setLinearFeedback({ ok: false, text: errorText(err) });
    } finally {
      setLinearBusy(null);
    }
  };

  const testLinear = async () => {
    setLinearBusy("test");
    setLinearFeedback(null);
    try {
      const res = await integrations.linear.test({
        ...(linearKey.trim() ? { api_key: linearKey.trim() } : {}),
      });
      if (res.teams?.length) setLinearTeams(res.teams);
      if (res.ok) {
        setLinear((prev) => ({ ...prev, viewer: res.viewer ?? prev.viewer }));
        setLinearFeedback({
          ok: true,
          text: res.viewer ? `Connected as ${res.viewer}.` : "Linear connection succeeded.",
        });
      } else {
        setLinearFeedback({ ok: false, text: "Could not verify the Linear connection." });
      }
    } catch (err) {
      setLinearFeedback({ ok: false, text: errorText(err) });
    } finally {
      setLinearBusy(null);
    }
  };

  const removeLinear = async () => {
    setLinearBusy("remove");
    setLinearFeedback(null);
    try {
      applyLinear(await integrations.linear.remove());
      setLinearKey("");
      setLinearTeams([]);
      forgetIssues();
      await onRefreshMcp?.();
      setLinearFeedback({ ok: true, text: "Linear disconnected." });
    } catch (err) {
      setLinearFeedback({ ok: false, text: errorText(err) });
    } finally {
      setLinearBusy(null);
    }
  };

  const saveSlack = async (override?: Partial<{ enabled: boolean; mode: "socket" | "webhook" }>) => {
    setSlackBusy("save");
    setSlackFeedback(null);
    try {
      const modeToSave = override?.mode ?? slackMode;
      const next = await integrations.slack.save({
        enabled: override?.enabled ?? slack.enabled,
        mode: modeToSave,
        allowed_users: parseAllowlist(slackUsers),
        allowed_channels: parseAllowlist(slackChannels),
        default_project_id: slackProjectId || null,
        channel_projects: slackChannelProjects,
        ...(slackSecret.trim() ? { signing_secret: slackSecret.trim() } : {}),
        ...(slackToken.trim() ? { bot_token: slackToken.trim() } : {}),
        ...(slackAppToken.trim() ? { app_token: slackAppToken.trim() } : {}),
      });
      applySlack(next);
      setSlackSecret("");
      setSlackToken("");
      setSlackAppToken("");
      if (next.has_bot_token) void loadSlackDirectory();
      setSlackFeedback({ ok: true, text: "Slack settings saved." });
    } catch (err) {
      setSlackFeedback({ ok: false, text: errorText(err) });
    } finally {
      setSlackBusy(null);
    }
  };

  const testSlack = async () => {
    setSlackBusy("test");
    setSlackFeedback(null);
    try {
      const res = await integrations.slack.test();
      if (res.ok) {
        setSlack((prev) => ({ ...prev, workspace: res.workspace ?? prev.workspace }));
        const label = [res.workspace, res.user].filter(Boolean).join(" · ");
        setSlackFeedback({
          ok: true,
          text: label ? `Connected to ${label}.` : "Slack connection succeeded.",
        });
        void loadSlackDirectory();
      } else {
        setSlackFeedback({ ok: false, text: "Could not verify the Slack connection." });
      }
    } catch (err) {
      setSlackFeedback({ ok: false, text: errorText(err) });
    } finally {
      setSlackBusy(null);
    }
  };

  const sendSlackTestPing = async () => {
    const channel = parseAllowlist(slackChannels)[0];
    if (!channel) {
      setSlackFeedback({ ok: false, text: "Pick or enter at least one allowed channel first." });
      return;
    }
    setSlackBusy("ping");
    setSlackFeedback(null);
    try {
      await integrations.slack.send(channel, "NB Code is connected to this channel.");
      setSlackFeedback({ ok: true, text: `Sent a test message to ${channel}.` });
    } catch (err) {
      setSlackFeedback({ ok: false, text: errorText(err) });
    } finally {
      setSlackBusy(null);
    }
  };

  const removeSlack = async () => {
    setSlackBusy("remove");
    setSlackFeedback(null);
    try {
      applySlack(await integrations.slack.remove());
      setSlackSecret("");
      setSlackToken("");
      setSlackAppToken("");
      setSlackDirUsers([]);
      setSlackDirChannels([]);
      setSlackDirWarning(null);
      setSlackFeedback({ ok: true, text: "Slack disconnected." });
    } catch (err) {
      setSlackFeedback({ ok: false, text: errorText(err) });
    } finally {
      setSlackBusy(null);
    }
  };

  const search = query.trim().toLowerCase();
  const visibleIds = (["github", "gitlab", "linear", "jira", "slack"] as BuiltInId[]).filter((id) => {
    const meta = BUILT_IN_META[id];
    const catOk = category === "All" || category === "Built-in" || category === meta.category;
    const qOk = !search || meta.title.toLowerCase().includes(search) || meta.keywords.includes(search);
    return catOk && qOk;
  });

  if (visibleIds.length === 0) return null;

  const selectedSlackUsers = new Set(parseAllowlist(slackUsers));
  const selectedSlackChannels = new Set(parseAllowlist(slackChannels));
  const gitlabTokenUrl = `https://${(gitlabHost.trim() || "gitlab.com").replace(/^https?:\/\//, "").split("/")[0]}/-/user_settings/personal_access_tokens?name=NB+Code&scopes=api`;
  const slackManifestJson = buildSlackManifest(slackMode, `https://<your-public-address>${slack.webhook_path}`);

  const inProjectFor = (card?: McpConnectorCard) =>
    card && projectId && leftOut && onToggleProjectMcp
      ? {
          on: !leftOut.includes(card.id),
          set: (on: boolean) => void onToggleProjectMcp(card.name, on),
        }
      : undefined;

  const toggleExpanded = (id: BuiltInId) => setExpanded((prev) => (prev === id ? null : id));
  const activeProjectTitle = projects.find((p) => p.id === projectId)?.title;

  return (
    <div data-builtin-integrations="true" className="min-w-0 space-y-2">
      <h3 className="px-1 pb-0.5 pt-1 text-xs font-medium tabular-nums text-[var(--fg-muted)]">
        Built-in · {visibleIds.length}
      </h3>

      {loadError && (
        <p
          role="alert"
          className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] text-[var(--danger)]"
        >
          {loadError}
        </p>
      )}

      {loading && (
        <p role="status" className="flex items-center gap-2 px-1 text-xs text-[var(--fg-subtle)]">
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
          Loading integrations…
        </p>
      )}

      <div className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
        {/* GitHub */}
        {visibleIds.includes("github") && (
          <IntegrationRow
            id="github"
            title="GitHub"
            description="Pull requests, issues, # mentions and agent tools."
            connected={github.signed_in}
            enabled={github.signed_in}
            detail={
              github.active_account
                ? `@${github.active_account}${githubMcpCard?.cached_tool_count ? ` · ${githubMcpCard.cached_tool_count} tools` : ""}`
                : null
            }
            open={expanded === "github"}
            onToggleOpen={() => toggleExpanded("github")}
            hideSwitch
          >
            <CapabilityPills
              items={[
                "Pull requests",
                "Issues",
                "# Mentions",
                "nb_pull_requests",
                ...(github.mcp_connected ? [`MCP${github.mcp_tool_count ? ` · ${github.mcp_tool_count} tools` : ""}`] : []),
              ]}
            />

            {github.signed_in ? (
              <div className="space-y-2.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 p-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <p className="text-[12px] font-medium text-[var(--fg)]">Signed in as @{github.active_account}</p>
                    <p className="text-[11px] text-[var(--fg-muted)]">
                      Uses GitHub’s CLI (`gh`) directly — no separate token needed for pull requests or issues.
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <button type="button" disabled={githubBusy !== null} onClick={() => void testGithub()} className={BTN_SECONDARY}>
                      {githubBusy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                      Check again
                    </button>
                    {!github.mcp_connected && (
                      <button type="button" disabled={githubBusy !== null} onClick={() => void syncGithubMcp()} className={BTN_PRIMARY}>
                        {githubBusy === "sync" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                        Enable agent tools
                      </button>
                    )}
                  </div>
                </div>
                {github.accounts.length > 1 && (
                  <div className="flex flex-wrap items-center gap-1.5 border-t border-[var(--border)] pt-2">
                    <span className="text-[11px] text-[var(--fg-subtle)]">Switch account:</span>
                    {github.accounts.map((acc) => (
                      <button
                        key={acc.login}
                        type="button"
                        disabled={githubBusy !== null || acc.active}
                        onClick={() => void switchGithubAccount(acc.login)}
                        className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11px] font-medium transition ${
                          acc.active
                            ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
                            : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] hover:border-[var(--border-strong)]"
                        }`}
                      >
                        {acc.active && <Check size={11} className="text-[var(--accent)]" />}@{acc.login}
                      </button>
                    ))}
                  </div>
                )}
              </div>
            ) : (
              <div className="space-y-2.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 p-3">
                <p className="text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
                  {github.installed
                    ? "Sign in to GitHub right in your browser — no terminal needed."
                    : "Install GitHub CLI once, then sign in directly from NB Code."}
                </p>
                {githubDevice?.status === "pending" && githubDevice.user_code && (
                  <div
                    data-github-device-code={githubDevice.user_code}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-3 py-2.5 text-[var(--fg)]"
                  >
                    <div className="space-y-0.5">
                      <span className="block text-[11px] text-[var(--fg-muted)]">One-time verification code</span>
                      <code className="font-mono text-[16px] font-semibold tracking-widest">{githubDevice.user_code}</code>
                    </div>
                    <div className="flex items-center gap-2">
                      <CopyButton label="Copy code" text={githubDevice.user_code} className={BTN_SECONDARY} />
                      {githubDevice.verification_uri && (
                        <a
                          href={githubDevice.verification_uri}
                          target="_blank"
                          rel="noopener noreferrer"
                          className={BTN_PRIMARY}
                        >
                          <ExternalLink size={13} />
                          Open GitHub
                        </a>
                      )}
                    </div>
                  </div>
                )}
                <div className="flex flex-wrap items-center gap-2">
                  {github.installed && (
                    <button
                      type="button"
                      disabled={githubBusy !== null || githubDevice?.status === "pending"}
                      onClick={() => void startGithubDeviceLogin()}
                      className={BTN_PRIMARY}
                    >
                      {githubBusy === "login" || githubDevice?.status === "pending" ? (
                        <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                      ) : (
                        <ExternalLink size={13} />
                      )}
                      {githubDevice?.status === "pending" ? "Waiting for browser…" : "Sign in with GitHub"}
                    </button>
                  )}
                  <button type="button" disabled={githubBusy !== null} onClick={() => void testGithub()} className={BTN_SECONDARY}>
                    {githubBusy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                    Check again
                  </button>
                </div>
                {!github.installed && github.sign_in_command && (
                  <div className="flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5">
                    <code className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-[var(--fg)]">
                      {github.sign_in_command}
                    </code>
                    <CopyButton label="Copy command" iconOnly text={github.sign_in_command} />
                  </div>
                )}
              </div>
            )}

            <UnifiedMcpToolsStrip
              card={githubMcpCard}
              inProject={inProjectFor(githubMcpCard)}
              busy={githubBusy !== null}
              onTest={githubMcpCard && onTestMcp ? () => void onTestMcp(githubMcpCard) : undefined}
            />

            <CardFeedback feedback={githubFeedback} />
          </IntegrationRow>
        )}

        {/* GitLab */}
        {visibleIds.includes("gitlab") && (
          <IntegrationRow
            id="gitlab"
            title="GitLab"
            description="Merge requests, issues, # mentions and agent tools."
            connected={gitlab.configured}
            enabled={gitlab.enabled}
            detail={
              [
                gitlab.viewer ? `@${gitlab.viewer}` : gitlab.auth_source === "oauth" ? "Browser sign-in" : null,
                gitlabMcpCard?.cached_tool_count ? `${gitlabMcpCard.cached_tool_count} tools` : null,
              ]
                .filter(Boolean)
                .join(" · ") || null
            }
            open={expanded === "gitlab"}
            onToggleOpen={() => toggleExpanded("gitlab")}
            switchLabel="Enable GitLab"
            switchDisabled={gitlabBusy !== null}
            onToggleSwitch={(enabled) => void saveGitlab({ enabled })}
          >
            <CapabilityPills
              items={[
                "Merge requests",
                "Issues",
                "# Mentions",
                "nb_pull_requests",
                ...(gitlab.auth_source === "oauth" ? ["Browser sign-in"] : []),
              ]}
            />

            {gitlab.detected_hosts && gitlab.detected_hosts.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-[11px] text-[var(--fg-subtle)]">Found in your projects:</span>
                {gitlab.detected_hosts.map((host) => (
                  <button
                    key={host}
                    type="button"
                    onClick={() => setGitlabHost(host)}
                    className={`rounded-full border px-2.5 py-0.5 font-mono text-[11px] transition ${
                      gitlabHost === host
                        ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
                        : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] hover:border-[var(--border-strong)]"
                    }`}
                  >
                    {host}
                  </button>
                ))}
              </div>
            )}

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FieldLabel label="Host" hint="Works with gitlab.com or your own server.">
                <input
                  type="text"
                  aria-label="GitLab host"
                  value={gitlabHost}
                  onChange={(e) => setGitlabHost(e.target.value)}
                  placeholder="gitlab.com"
                  autoComplete="off"
                  autoCapitalize="off"
                  spellCheck={false}
                  className={INPUT}
                />
              </FieldLabel>
              <FieldLabel label="Personal access token" hint={gitlab.configured ? KEPT : undefined}>
                <input
                  type="password"
                  aria-label="GitLab personal access token"
                  value={gitlabToken}
                  onChange={(e) => setGitlabToken(e.target.value)}
                  placeholder={gitlab.configured ? "Saved in keychain" : "Paste personal access token"}
                  autoComplete="off"
                  className={INPUT}
                />
              </FieldLabel>
            </div>

            <CardFeedback feedback={gitlabFeedback} />

            <div className="flex flex-wrap items-center gap-2">
              {onStartOAuth && (gitlabHost.trim() === "" || gitlabHost.trim().toLowerCase() === "gitlab.com") && (
                <button
                  type="button"
                  disabled={gitlabBusy !== null}
                  onClick={() => {
                    setGitlabBusy("oauth");
                    void onStartOAuth("gitlab").finally(() => setGitlabBusy(null));
                  }}
                  className={BTN_PRIMARY}
                >
                  {gitlabBusy === "oauth" ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <ExternalLink size={13} />}
                  Sign in with GitLab
                </button>
              )}
              {gitlab.glab_available && (
                <button type="button" disabled={gitlabBusy !== null} onClick={() => void importGlab()} className={BTN_SECONDARY}>
                  {gitlabBusy === "glab" ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <Terminal size={13} />}
                  Import from glab CLI
                </button>
              )}
              <button type="button" disabled={gitlabBusy !== null} onClick={() => void saveGitlab()} className={BTN_PRIMARY}>
                {gitlabBusy === "save" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Save
              </button>
              <button type="button" disabled={gitlabBusy !== null} onClick={() => void testGitlab()} className={BTN_SECONDARY}>
                {gitlabBusy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Test connection
              </button>
              <ConfirmButton
                label="Remove GitLab"
                question="Remove GitLab?"
                confirm="Remove"
                disabled={gitlabBusy !== null || !gitlab.configured}
                onConfirm={() => void removeGitlab()}
                className={`${BTN_SECONDARY} text-[var(--fg-muted)] hover:text-[var(--danger)]`}
              >
                Remove
              </ConfirmButton>
              <a
                href={gitlabTokenUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="ml-auto inline-flex items-center gap-1 text-[11.5px] font-medium text-[var(--accent)] hover:underline"
              >
                <KeyRound size={12} />
                Create token
              </a>
            </div>

            <UnifiedMcpToolsStrip
              card={gitlabMcpCard}
              inProject={inProjectFor(gitlabMcpCard)}
              busy={gitlabBusy !== null}
              onTest={gitlabMcpCard && onTestMcp ? () => void onTestMcp(gitlabMcpCard) : undefined}
            />
          </IntegrationRow>
        )}

        {/* Linear */}
        {visibleIds.includes("linear") && (
          <IntegrationRow
            id="linear"
            title="Linear"
            description="Issues, # mentions, start threads and native agent tools."
            connected={linear.configured}
            enabled={linear.enabled}
            detail={
              [
                linear.viewer,
                !linear.viewer && linear.auth_source === "oauth" ? "Browser sign-in" : null,
                linearMcpCard?.cached_tool_count ? `${linearMcpCard.cached_tool_count} tools` : null,
              ]
                .filter(Boolean)
                .join(" · ") || null
            }
            open={expanded === "linear"}
            onToggleOpen={() => toggleExpanded("linear")}
            switchLabel="Enable Linear"
            switchDisabled={linearBusy !== null}
            onToggleSwitch={(enabled) => void saveLinear({ enabled })}
          >
            <CapabilityPills
              items={[
                "Issues",
                "# Mentions",
                "Start threads",
                "nb_linear_*",
                ...(linear.auth_source === "oauth" ? ["Browser sign-in"] : []),
              ]}
            />

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <FieldLabel label="API key" hint={linear.configured ? KEPT : "Optional if you sign in with your browser."}>
                <input
                  type="password"
                  aria-label="Linear API key"
                  value={linearKey}
                  onChange={(e) => setLinearKey(e.target.value)}
                  placeholder={linear.configured ? "Saved in keychain" : "Paste API key"}
                  autoComplete="off"
                  className={INPUT}
                />
              </FieldLabel>
              <FieldLabel label="Default team" hint="Used across projects unless overridden below.">
                <select
                  aria-label="Default team"
                  value={linearTeamId}
                  onChange={(e) => setLinearTeamId(e.target.value)}
                  className={INPUT}
                >
                  <option value="">All teams</option>
                  {linearTeams.map((team) => (
                    <option key={team.id} value={team.id}>
                      {team.key} — {team.name}
                    </option>
                  ))}
                </select>
              </FieldLabel>
              {projectId && projectId !== "no-project" && linearTeams.length > 0 && (
                <FieldLabel
                  label={`Team for ${activeProjectTitle || "this project"}`}
                  hint="Overrides the default team when browsing or creating issues here."
                >
                  <select
                    aria-label="Project team"
                    value={linearProjectTeamId}
                    onChange={(e) => setLinearProjectTeamId(e.target.value)}
                    className={INPUT}
                  >
                    <option value="">Use default team</option>
                    {linearTeams.map((team) => (
                      <option key={team.id} value={team.id}>
                        {team.key} — {team.name}
                      </option>
                    ))}
                  </select>
                </FieldLabel>
              )}
            </div>

            {linear.configured && linear.enabled && (
              <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 p-2.5">
                {creatingLinear ? (
                  <div className="space-y-2">
                    <input
                      type="text"
                      aria-label="New Linear issue title"
                      placeholder="Issue title"
                      value={newIssueTitle}
                      onChange={(e) => setNewIssueTitle(e.target.value)}
                      className={INPUT}
                    />
                    <textarea
                      aria-label="New Linear issue description"
                      placeholder="Optional description"
                      value={newIssueDesc}
                      onChange={(e) => setNewIssueDesc(e.target.value)}
                      className={TEXTAREA}
                    />
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        disabled={linearBusy !== null || !newIssueTitle.trim()}
                        onClick={() => void createLinearIssue()}
                        className={BTN_PRIMARY}
                      >
                        {linearBusy === "create" && <Loader2 className="h-3 w-3 animate-spin" />}
                        Create issue
                      </button>
                      <button type="button" onClick={() => setCreatingLinear(false)} className={BTN_SECONDARY}>
                        Cancel
                      </button>
                    </div>
                  </div>
                ) : (
                  <button type="button" onClick={() => setCreatingLinear(true)} className={BTN_SECONDARY}>
                    <Plus size={13} />
                    New Linear issue
                  </button>
                )}
              </div>
            )}

            <CardFeedback feedback={linearFeedback} />

            <div className="flex flex-wrap items-center gap-2">
              {onStartOAuth && (
                <button
                  type="button"
                  disabled={linearBusy !== null}
                  onClick={() => {
                    setLinearBusy("oauth");
                    void onStartOAuth("linear").finally(() => setLinearBusy(null));
                  }}
                  className={BTN_PRIMARY}
                >
                  {linearBusy === "oauth" ? <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" /> : <ExternalLink size={13} />}
                  Sign in with Linear
                </button>
              )}
              <button type="button" disabled={linearBusy !== null} onClick={() => void saveLinear()} className={BTN_PRIMARY}>
                {linearBusy === "save" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Save
              </button>
              <button type="button" disabled={linearBusy !== null} onClick={() => void testLinear()} className={BTN_SECONDARY}>
                {linearBusy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Test connection
              </button>
              <ConfirmButton
                label="Remove Linear"
                question="Remove Linear?"
                confirm="Remove"
                disabled={linearBusy !== null || !linear.configured}
                onConfirm={() => void removeLinear()}
                className={`${BTN_SECONDARY} text-[var(--fg-muted)] hover:text-[var(--danger)]`}
              >
                Remove
              </ConfirmButton>
              <a
                href={LINEAR_KEYS}
                target="_blank"
                rel="noopener noreferrer"
                className="ml-auto inline-flex items-center gap-1 text-[11.5px] font-medium text-[var(--accent)] hover:underline"
              >
                <KeyRound size={12} />
                Create API key
              </a>
            </div>

            <UnifiedMcpToolsStrip
              card={linearMcpCard}
              inProject={inProjectFor(linearMcpCard)}
              busy={linearBusy !== null}
              onTest={linearMcpCard && onTestMcp ? () => void onTestMcp(linearMcpCard) : undefined}
            />
          </IntegrationRow>
        )}

        {/* Jira */}
        {visibleIds.includes("jira") && !loading && !loadError && (
          <JiraCard
            account={jiraAccount}
            open={expanded === "jira"}
            onToggleOpen={() => toggleExpanded("jira")}
            onChange={setJiraAccount}
          />
        )}

        {/* Slack */}
        {visibleIds.includes("slack") && (
          <IntegrationRow
            id="slack"
            title="Slack"
            description="Start chats from @mentions or DMs, read channels and post replies."
            connected={slackConnected}
            enabled={slack.enabled}
            detail={
              [
                slack.workspace,
                slackMode === "socket" && slack.socket_status === "connected" ? "Live · Socket Mode" : null,
              ]
                .filter(Boolean)
                .join(" · ") || null
            }
            open={expanded === "slack"}
            onToggleOpen={() => toggleExpanded("slack")}
            switchLabel="Enable Slack"
            switchDisabled={slackBusy !== null}
            onToggleSwitch={(enabled) => void saveSlack({ enabled })}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CapabilityPills items={["Start chats", "Thread replies", "nb_slack_*", "Always supervised"]} />
              <div
                role="group"
                aria-label="Slack connection mode"
                className="nb-segmented-glass inline-flex gap-0.5 rounded-lg p-0.5 text-[11px]"
              >
                <button
                  type="button"
                  data-slack-mode="socket"
                  aria-pressed={slackMode === "socket"}
                  onClick={() => setSlackMode("socket")}
                  className={`rounded-md px-2 py-1 font-medium transition ${
                    slackMode === "socket" ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  Socket Mode (No tunnel)
                </button>
                <button
                  type="button"
                  data-slack-mode="webhook"
                  aria-pressed={slackMode === "webhook"}
                  onClick={() => setSlackMode("webhook")}
                  className={`rounded-md px-2 py-1 font-medium transition ${
                    slackMode === "webhook" ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  Public webhook
                </button>
              </div>
            </div>

            {slackMode === "socket" && slack.enabled && (
              <div className="flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)]/70 px-3 py-2 text-[11.5px]">
                <Radio
                  size={13}
                  className={
                    slack.socket_status === "connected"
                      ? "text-[var(--success)]"
                      : slack.socket_status === "error"
                        ? "text-[var(--danger)]"
                        : "text-[var(--warning)]"
                  }
                />
                <span className="font-medium text-[var(--fg)]">
                  {slack.socket_status === "connected"
                    ? "Socket Mode connected — listening directly without any public URL or firewall port."
                    : slack.socket_status === "connecting"
                      ? "Connecting to Slack Socket Mode…"
                      : slack.socket_error || "Save an App-Level Token (`xapp-…`) with connections:write scope to connect."}
                </span>
              </div>
            )}

            <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 px-3 py-2.5 text-[11.5px]">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-[var(--fg-muted)]">
                  {slackMode === "socket"
                    ? "Create a Slack app from our Socket Mode manifest — no public URL or Tailscale Funnel needed."
                    : "Create a Slack app from our manifest, open your webhook address, and paste its signing secret & bot token."}
                </span>
                <div className="flex flex-wrap items-center gap-2">
                  <CopyButton label="Copy app manifest" text={slackManifestJson} className={BTN_SECONDARY} />
                  <a
                    href={SLACK_APPS}
                    target="_blank"
                    rel="noopener noreferrer"
                    className={`${BTN_SECONDARY} text-[var(--accent)]`}
                  >
                    <ExternalLink size={13} />
                    Open Slack Apps
                  </a>
                </div>
              </div>
              {slackMode === "webhook" && (
                <PublicAddress label="Webhook address for your Slack app" who="your Slack app" port={slack.port} path={slack.webhook_path} />
              )}
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {slackMode === "socket" ? (
                <FieldLabel
                  label="App-level token"
                  hint={slack.has_app_token ? KEPT : "Starts with xapp- (Basic Information → App-Level Tokens → connections:write)."}
                >
                  <input
                    type="password"
                    aria-label="Slack app token"
                    value={slackAppToken}
                    onChange={(e) => setSlackAppToken(e.target.value)}
                    placeholder={slack.has_app_token ? "Saved in keychain" : "xapp-…"}
                    autoComplete="off"
                    className={INPUT}
                  />
                </FieldLabel>
              ) : (
                <FieldLabel label="Signing secret" hint={slack.has_signing_secret ? KEPT : undefined}>
                  <input
                    type="password"
                    aria-label="Slack signing secret"
                    value={slackSecret}
                    onChange={(e) => setSlackSecret(e.target.value)}
                    placeholder={slack.has_signing_secret ? "Saved in keychain" : "Paste signing secret"}
                    autoComplete="off"
                    className={INPUT}
                  />
                </FieldLabel>
              )}
              <FieldLabel label="Bot token" hint={slack.has_bot_token ? KEPT : "Starts with xoxb-"}>
                <input
                  type="password"
                  aria-label="Slack bot token"
                  value={slackToken}
                  onChange={(e) => setSlackToken(e.target.value)}
                  placeholder={slack.has_bot_token ? "Saved in keychain" : "xoxb-…"}
                  autoComplete="off"
                  className={INPUT}
                />
              </FieldLabel>
            </div>

            <FieldLabel label="Default project" hint="Chats from Slack start here unless routed by channel below.">
              <select
                aria-label="Default project"
                value={slackProjectId}
                onChange={(e) => setSlackProjectId(e.target.value)}
                className={INPUT}
              >
                <option value="">Choose a project</option>
                {projects.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.title}
                  </option>
                ))}
              </select>
            </FieldLabel>

            {/* Native Slack People & Channels picker when Bot Token is connected */}
            {slack.has_bot_token && (
              <div className="space-y-2.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/70 p-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11.5px] font-medium text-[var(--fg)]">Pick allowed people & channels</span>
                  <button
                    type="button"
                    disabled={slackDirLoading}
                    onClick={() => void loadSlackDirectory()}
                    className={BTN_SECONDARY}
                  >
                    <RefreshCw size={12} className={slackDirLoading ? "animate-spin" : ""} />
                    Refresh list
                  </button>
                </div>

                {slackDirWarning && <p className="text-[11px] text-[var(--warning)]">{slackDirWarning}</p>}

                {slackDirUsers.length > 0 && (
                  <div className="space-y-1.5">
                    <span className="block text-[11px] font-medium text-[var(--fg-muted)]">People</span>
                    <div className="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto">
                      {slackDirUsers.map((u) => {
                        const picked = selectedSlackUsers.has(u.id);
                        const label = u.display_name || u.real_name || u.name || u.id;
                        return (
                          <button
                            key={u.id}
                            type="button"
                            data-slack-user={u.id}
                            aria-pressed={picked}
                            onClick={() => setSlackUsers((prev) => toggleInList(prev, u.id))}
                            className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-[11px] font-medium transition ${
                              picked
                                ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
                                : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] hover:border-[var(--border-strong)]"
                            }`}
                          >
                            {picked ? <Check size={11} className="text-[var(--accent)]" /> : <User size={11} />}
                            <span>{label}</span>
                            <span className="font-mono text-[10px] text-[var(--fg-subtle)]">{u.id}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {slackDirChannels.length > 0 && (
                  <div className="space-y-1.5">
                    <span className="block text-[11px] font-medium text-[var(--fg-muted)]">Channels</span>
                    <div className="flex max-h-28 flex-wrap gap-1.5 overflow-y-auto">
                      {slackDirChannels.map((c) => {
                        const picked = selectedSlackChannels.has(c.id);
                        return (
                          <button
                            key={c.id}
                            type="button"
                            data-slack-channel={c.id}
                            aria-pressed={picked}
                            onClick={() => setSlackChannels((prev) => toggleInList(prev, c.id))}
                            className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-[11px] font-medium transition ${
                              picked
                                ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--fg)]"
                                : "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] hover:border-[var(--border-strong)]"
                            }`}
                          >
                            {picked ? (
                              <Check size={11} className="text-[var(--accent)]" />
                            ) : c.is_private ? (
                              <Lock size={11} />
                            ) : (
                              <Hash size={11} />
                            )}
                            <span>{c.name}</span>
                            <span className="font-mono text-[10px] text-[var(--fg-subtle)]">{c.id}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}

                {/* Per-channel project routing for selected channels */}
                {selectedSlackChannels.size > 0 && projects.length > 1 && (
                  <div className="space-y-1.5 border-t border-[var(--border)] pt-2">
                    <span className="block text-[11px] font-medium text-[var(--fg-muted)]">Channel → project routing (optional)</span>
                    <div className="space-y-1.5">
                      {[...selectedSlackChannels].map((chId) => {
                        const ch = slackDirChannels.find((c) => c.id === chId);
                        return (
                          <div key={chId} className="flex items-center gap-2">
                            <span className="min-w-[110px] truncate font-mono text-[11px] text-[var(--fg)]">
                              {ch ? `#${ch.name}` : chId}
                            </span>
                            <select
                              aria-label={`Project for ${ch?.name || chId}`}
                              value={slackChannelProjects[chId] ?? ""}
                              onChange={(e) => {
                                const val = e.target.value;
                                setSlackChannelProjects((prev) => {
                                  const next = { ...prev };
                                  if (val) next[chId] = val;
                                  else delete next[chId];
                                  return next;
                                });
                              }}
                              className={`${FIELD} flex-1`}
                            >
                              <option value="">Default project</option>
                              {projects.map((p) => (
                                <option key={p.id} value={p.id}>
                                  {p.title}
                                </option>
                              ))}
                            </select>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>
            )}

            {(slackManualOpen || (slackDirUsers.length === 0 && slackDirChannels.length === 0)) ? (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <FieldLabel
                  label="Allowed user IDs"
                  hint="One per line. While this is empty, nobody can start a chat."
                >
                  <textarea
                    aria-label="Allowed user IDs"
                    value={slackUsers}
                    onChange={(e) => setSlackUsers(e.target.value)}
                    placeholder={"U012345\nU067890"}
                    spellCheck={false}
                    className={TEXTAREA}
                  />
                </FieldLabel>
                <FieldLabel
                  label="Allowed channel IDs"
                  hint="One per line. While this is empty, nobody can start a chat."
                >
                  <textarea
                    aria-label="Allowed channel IDs"
                    value={slackChannels}
                    onChange={(e) => setSlackChannels(e.target.value)}
                    placeholder={"C012345\nD067890"}
                    spellCheck={false}
                    className={TEXTAREA}
                  />
                </FieldLabel>
              </div>
            ) : (
              <button
                type="button"
                onClick={() => setSlackManualOpen(true)}
                className="text-[11px] font-medium text-[var(--accent)] hover:underline"
              >
                Edit user and channel IDs manually
              </button>
            )}

            <p className="flex items-start gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-3 py-2 text-[11.5px] text-[var(--fg-muted)]">
              <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent)]" aria-hidden="true" />
              <span>
                It asks before every change even in an unsupervised project. The project’s agent has to be Claude Code or a model with an API key.
              </span>
            </p>

            <CardFeedback feedback={slackFeedback} />

            <div className="flex flex-wrap items-center gap-2">
              <button type="button" disabled={slackBusy !== null} onClick={() => void saveSlack()} className={BTN_PRIMARY}>
                {slackBusy === "save" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Save
              </button>
              <button type="button" disabled={slackBusy !== null} onClick={() => void testSlack()} className={BTN_SECONDARY}>
                {slackBusy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                Test connection
              </button>
              {slack.has_bot_token && selectedSlackChannels.size > 0 && (
                <button type="button" disabled={slackBusy !== null} onClick={() => void sendSlackTestPing()} className={BTN_SECONDARY}>
                  {slackBusy === "ping" ? <Loader2 className="h-3 w-3 animate-spin" /> : <Send size={12} />}
                  Send test message
                </button>
              )}
              <ConfirmButton
                label="Disconnect Slack"
                question="Disconnect Slack?"
                confirm="Disconnect"
                disabled={slackBusy !== null || (!slack.has_signing_secret && !slack.has_bot_token && !slack.has_app_token)}
                onConfirm={() => void removeSlack()}
                className={`${BTN_SECONDARY} text-[var(--fg-muted)] hover:text-[var(--danger)]`}
              >
                Disconnect
              </ConfirmButton>
            </div>
          </IntegrationRow>
        )}
      </div>
    </div>
  );
}

function JiraCard({
  account,
  open,
  onToggleOpen,
  onChange,
}: {
  account: JiraAccount | null;
  open: boolean;
  onToggleOpen: () => void;
  onChange: (account: JiraAccount | null) => void;
}) {
  const [site, setSite] = useState(account?.site.replace(/^https:\/\//, "") ?? "");
  const [email, setEmail] = useState(account?.email ?? "");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"save" | "test" | "remove" | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const cloud = !site.includes(".") || /\.atlassian\.net\b/i.test(site);
  const run = async (what: "save" | "test" | "remove", job: () => Promise<string>) => {
    setBusy(what);
    setFeedback(null);
    try {
      setFeedback({ ok: true, text: await job() });
      forgetIssues();
    } catch (err) {
      setFeedback({ ok: false, text: problemOf(err).text });
    } finally {
      setBusy(null);
    }
  };
  const save = () =>
    run("save", async () => {
      const { account: next } = await jira.connect({ site: site.trim(), email: cloud ? email.trim() : "", token: token.trim() });
      onChange(next);
      setToken("");
      return `Connected as ${next.name}.`;
    });
  return (
    <IntegrationRow
      id="jira"
      title="Jira"
      description="Issues, # mentions, start threads and native agent tools."
      connected={!!account}
      enabled={!!account?.enabled}
      detail={account?.name}
      open={open}
      onToggleOpen={onToggleOpen}
      switchLabel="Enable Jira"
      switchDisabled={busy !== null || !account}
      onToggleSwitch={(enabled) =>
        void run("save", async () => {
          onChange((await jira.turn(enabled)).account);
          return enabled ? "Jira is on." : "Jira is off.";
        })
      }
    >
      <CapabilityPills items={["Issues", "# Mentions", "Start threads", "nb_jira_*"]} />

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <FieldLabel label="Address">
          <input
            type="text"
            aria-label="Jira address"
            value={site}
            onChange={(e) => setSite(e.target.value)}
            placeholder="acme.atlassian.net"
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            className={INPUT}
          />
        </FieldLabel>
        {cloud && (
          <FieldLabel label="Email">
            <input
              type="email"
              aria-label="Jira email"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              placeholder="you@example.com"
              autoComplete="email"
              className={INPUT}
            />
          </FieldLabel>
        )}
        <FieldLabel
          label={cloud ? "API token" : "Personal access token"}
          hint={account ? KEPT : cloud ? undefined : "Make one in Jira under Profile, Personal Access Tokens."}
        >
          <input
            type="password"
            aria-label="Jira token"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder={account ? "Saved in keychain" : "Paste token"}
            autoComplete="off"
            className={INPUT}
          />
        </FieldLabel>
      </div>

      <CardFeedback feedback={feedback} />

      <div className="flex flex-wrap items-center gap-2">
        <button type="button" disabled={busy !== null || !site.trim()} onClick={() => void save()} className={BTN_PRIMARY}>
          {busy === "save" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
          Save
        </button>
        <button
          type="button"
          disabled={busy !== null || !account?.enabled}
          onClick={() =>
            void run("test", async () => {
              await jira.projects("");
              return `Connected as ${account?.name}.`;
            })
          }
          className={BTN_SECONDARY}
        >
          {busy === "test" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
          Test connection
        </button>
        <ConfirmButton
          label="Remove Jira"
          question="Remove Jira?"
          confirm="Remove"
          disabled={busy !== null || !account}
          onConfirm={() =>
            void run("remove", async () => {
              onChange((await jira.disconnect()).account);
              setToken("");
              return "Jira disconnected.";
            })
          }
          className={`${BTN_SECONDARY} text-[var(--fg-muted)] hover:text-[var(--danger)]`}
        >
          Remove
        </ConfirmButton>
        {cloud && !account && (
          <a
            href={JIRA_TOKENS}
            target="_blank"
            rel="noopener noreferrer"
            className="ml-auto inline-flex items-center gap-1 text-[11.5px] font-medium text-[var(--accent)] hover:underline"
          >
            <KeyRound size={12} />
            Make a token at Atlassian
          </a>
        )}
      </div>
    </IntegrationRow>
  );
}
