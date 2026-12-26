import { jsonFetch } from "./api";
import type { Thread } from "./types";

export interface DetectedIntegration {
  id: string;
  name: string;
  kind: "builtin" | "catalog";
  reason: string;
  connected: boolean;
  host?: string | null;
}

export interface GitHubAccount {
  login: string;
  active: boolean;
}

export interface GitHubDeviceLoginState {
  status: "idle" | "pending" | "completed" | "failed";
  user_code: string | null;
  verification_uri: string | null;
  message: string | null;
}

export interface GitHubStatus {
  host: string;
  installed: boolean;
  signed_in: boolean;
  active_account: string | null;
  accounts: GitHubAccount[];
  sign_in_command: string | null;
  mcp_configured: boolean;
  mcp_enabled: boolean;
  mcp_connected: boolean;
  mcp_tool_count: number;
}

export interface GitLabStatus {
  enabled: boolean;
  host: string;
  configured: boolean;
  auth_source?: "token" | "oauth" | "none";
  viewer: string | null;
  glab_available?: boolean;
  detected_hosts?: string[];
}

export interface GitLabTestResult {
  ok: boolean;
  viewer: string | null;
  host: string;
}

export interface LinearState {
  id: string;
  name: string;
  type: string;
}

export interface LinearTeamSummary {
  id: string;
  key: string;
  name: string;
}

export interface LinearTeam extends LinearTeamSummary {
  states: LinearState[];
}

export interface LinearStatus {
  enabled: boolean;
  configured: boolean;
  auth_source?: "api_key" | "oauth" | "none";
  default_team_id: string | null;
  project_teams?: Record<string, string>;
  viewer: string | null;
}

export interface LinearTestResult {
  ok: boolean;
  viewer: string | null;
  teams: LinearTeamSummary[];
}

export interface LinearIssue {
  id: string;
  identifier: string;
  title: string;
  description: string;
  url: string;
  branch_name: string | null;
  priority: number;
  state: LinearState;
  team: LinearTeamSummary;
  assignee: string | null;
  updated_at: string;
}

export interface LinearStartThreadResult {
  thread: Thread;
  issue: LinearIssue;
}

export interface LinearSyncResult {
  ok: boolean;
  comment_id: string | null;
  state_updated: boolean;
}

export interface SlackStatus {
  enabled: boolean;
  mode?: "socket" | "webhook";
  allowed_users: string[];
  allowed_channels: string[];
  default_project_id: string | null;
  channel_projects?: Record<string, string>;
  workspace: string | null;
  has_signing_secret: boolean;
  has_bot_token: boolean;
  has_app_token?: boolean;
  socket_status?: "disconnected" | "connecting" | "connected" | "error";
  socket_error?: string | null;
  webhook_path: string;
  port: string;
}

export interface SlackTestResult {
  ok: boolean;
  workspace: string | null;
  user: string | null;
  bot_id: string | null;
}

export interface SlackDirectoryUser {
  id: string;
  name: string;
  real_name: string;
  display_name: string;
}

export interface SlackDirectoryChannel {
  id: string;
  name: string;
  is_private: boolean;
  is_im: boolean;
}

export interface SlackDirectoryResult {
  users: SlackDirectoryUser[];
  channels: SlackDirectoryChannel[];
  warning: string | null;
}

const put = <T>(url: string, body: unknown) =>
  jsonFetch<T>(url, { method: "PUT", body: JSON.stringify(body) });

const post = <T>(url: string, body: unknown) =>
  jsonFetch<T>(url, { method: "POST", body: JSON.stringify(body) });

export const integrations = {
  detect: (projectId: string) =>
    jsonFetch<{ project_id: string; project_title: string; detected: DetectedIntegration[] }>(
      `/api/projects/${encodeURIComponent(projectId)}/integrations/detect`,
    ),
  github: {
    status: () => jsonFetch<GitHubStatus>("/api/integrations/github"),
    test: () => post<GitHubStatus & { ok: boolean }>("/api/integrations/github/test", {}),
    syncMcp: () => post<GitHubStatus & { ok: boolean }>("/api/integrations/github/sync-mcp", {}),
    switchAccount: (login: string) =>
      post<GitHubStatus & { ok: boolean }>("/api/integrations/github/switch-account", { login }),
    deviceLoginStart: () => post<GitHubDeviceLoginState>("/api/integrations/github/device-login", {}),
    deviceLoginStatus: () => jsonFetch<GitHubDeviceLoginState>("/api/integrations/github/device-login"),
  },
  gitlab: {
    status: () => jsonFetch<GitLabStatus>("/api/integrations/gitlab"),
    save: (body: { enabled?: boolean; host?: string; token?: string }) =>
      put<GitLabStatus>("/api/integrations/gitlab", body),
    remove: () => jsonFetch<GitLabStatus>("/api/integrations/gitlab", { method: "DELETE" }),
    test: (body: { host?: string; token?: string } = {}) =>
      post<GitLabTestResult>("/api/integrations/gitlab/test", body),
    importGlab: (host?: string) => post<GitLabStatus>("/api/integrations/gitlab/import-glab", host ? { host } : {}),
  },
  linear: {
    status: () => jsonFetch<LinearStatus>("/api/integrations/linear"),
    save: (body: {
      enabled?: boolean;
      api_key?: string;
      default_team_id?: string | null;
      project_teams?: Record<string, string>;
    }) => put<LinearStatus>("/api/integrations/linear", body),
    remove: () => jsonFetch<LinearStatus>("/api/integrations/linear", { method: "DELETE" }),
    test: (body: { api_key?: string } = {}) =>
      post<LinearTestResult>("/api/integrations/linear/test", body),
    teams: () => jsonFetch<{ teams: LinearTeam[] }>("/api/integrations/linear/teams"),
    issues: (q = "", teamId?: string, mine = false, projectId?: string) => {
      const params = new URLSearchParams();
      if (q.trim()) params.set("q", q.trim());
      if (teamId) params.set("team_id", teamId);
      if (projectId) params.set("project_id", projectId);
      params.set("mine", String(mine));
      return jsonFetch<{ issues: LinearIssue[] }>(`/api/integrations/linear/issues?${params.toString()}`);
    },
    createIssue: (body: { title: string; description?: string; team_id?: string; project_id?: string; priority?: number }) =>
      post<{ ok: boolean; issue: LinearIssue }>("/api/integrations/linear/issues", body),
    startThread: (projectId: string, issueId: string) =>
      post<LinearStartThreadResult>("/api/integrations/linear/start-thread", {
        project_id: projectId,
        issue_id: issueId,
      }),
    /** The issue a thread began with. */
    ofThread: (threadId: string) =>
      jsonFetch<{ issue: { id: string; identifier: string } | null }>(`/api/threads/${threadId}/linear`),
    sync: (body: { issue_id: string; pr_url?: string; comment?: string; state_id?: string }) =>
      post<LinearSyncResult>("/api/integrations/linear/sync", body),
  },
  slack: {
    status: () => jsonFetch<SlackStatus>("/api/integrations/slack"),
    save: (body: {
      enabled?: boolean;
      mode?: "socket" | "webhook";
      allowed_users?: string[];
      allowed_channels?: string[];
      default_project_id?: string | null;
      channel_projects?: Record<string, string>;
      signing_secret?: string;
      bot_token?: string;
      app_token?: string;
    }) => put<SlackStatus>("/api/integrations/slack", body),
    remove: () => jsonFetch<SlackStatus>("/api/integrations/slack", { method: "DELETE" }),
    test: () => post<SlackTestResult>("/api/integrations/slack/test", {}),
    directory: () => jsonFetch<SlackDirectoryResult>("/api/integrations/slack/directory"),
    send: (channel: string, text: string, thread_ts?: string) =>
      post<{ ok: boolean; channel: string; ts: string | null }>("/api/integrations/slack/send", {
        channel,
        text,
        ...(thread_ts ? { thread_ts } : {}),
      }),
  },
};
