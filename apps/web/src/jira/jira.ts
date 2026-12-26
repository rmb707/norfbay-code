import { jsonFetch } from "../api";
import type { Thread } from "../types";

export interface JiraAccount {
  site: string;
  email: string;
  name: string;
  /** It can stay connected without being asked. */
  enabled: boolean;
}

export interface JiraRow {
  key: string;
  url: string;
  title: string;
  status: string;
  /** Whatever the company calls its states, they are one of these. */
  stage: "waiting" | "started" | "done";
  kind: string;
  priority: string;
  assignee: string;
  updated_at: string;
}

export interface JiraIssue extends JiraRow {
  description: string;
  reporter: string;
  created_at: string;
  labels: string[];
  related: { key: string; title: string; how: string; url: string }[];
  comments: { id: string; author: string; body: string; created_at: string }[];
  older_comments: number;
  /** The states it can go to now. */
  moves: { id: string; to: string }[];
  mine: boolean;
}

export type JiraNarrow = "open" | "mine" | "done";
export type JiraAction = { kind: "comment"; body: string } | { kind: "move"; to: string } | { kind: "assign"; to_me: boolean };
/** Where a project here stands: `project` is the key of its Jira project. */
export type JiraPlace = { account: JiraAccount | null; project: string | null };

const send = <T>(method: string, path: string, body?: unknown) => jsonFetch<T>(path, { method, body: body === undefined ? undefined : JSON.stringify(body) });
const query = (values: Record<string, string>) => new URLSearchParams(values).toString();

export const jira = {
  account: () => jsonFetch<{ account: JiraAccount | null }>("/api/jira"),
  connect: (account: { site: string; email: string; token: string }) => send<{ account: JiraAccount }>("PUT", "/api/jira", account),
  turn: (enabled: boolean) => send<{ account: JiraAccount | null }>("POST", "/api/jira", { enabled }),
  disconnect: () => send<{ account: null }>("DELETE", "/api/jira"),
  projects: (q: string) => jsonFetch<{ projects: { key: string; name: string }[] }>(`/api/jira/projects?${query({ q })}`),
  of: (projectId: string) => jsonFetch<JiraPlace>(`/api/projects/${projectId}/jira`),
  choose: (projectId: string, key: string | null) => send<JiraPlace>("PUT", `/api/projects/${projectId}/jira`, { key }),
  list: (projectId: string, narrow: JiraNarrow, q: string) =>
    jsonFetch<{ project: string; site: string; rows: JiraRow[] }>(`/api/projects/${projectId}/jira/issues?${query({ narrow, q })}`),
  kinds: (projectId: string) => jsonFetch<{ kinds: string[] }>(`/api/projects/${projectId}/jira/kinds`),
  create: (projectId: string, issue: { title: string; description: string; kind: string }) =>
    send<JiraIssue>("POST", `/api/projects/${projectId}/jira/issues`, issue),
  issue: (key: string) => jsonFetch<JiraIssue>(`/api/jira/issues/${encodeURIComponent(key)}`),
  act: (key: string, action: JiraAction) => send<JiraIssue>("POST", `/api/jira/issues/${encodeURIComponent(key)}`, action),
  workOn: (projectId: string, key: string) => send<{ thread: Thread }>("POST", `/api/projects/${projectId}/jira/work-on`, { key }),
};

/** Opens the Jira issues of a project. From anywhere in the page. */
export const openJira = (projectId: string) => window.dispatchEvent(new CustomEvent("nb-open-jira", { detail: { projectId } }));

/** Jira's own marks as Markdown. What isn't known stays as it was written. */
export function fromWiki(text: string): string {
  // Code is taken out first, because nothing in it is a mark.
  const code: string[] = [];
  const keep = (block: string) => `\u0000${code.push(block) - 1}\u0000`;
  return text
    .replace(/\r\n?/g, "\n")
    .replace(/\u0000/g, "")
    .replace(/\{(code|noformat)(?::([^}]*))?\}([\s\S]*?)\{\1\}/g, (_, _kind, about = "", body: string) => {
      const language = /^(?:language=)?([a-z+#]+)(?:\||$)/i.exec(about)?.[1]?.toLowerCase() ?? "";
      const fence = "`".repeat(Math.max(3, ...[...body.matchAll(/`+/g)].map(([run]) => run.length + 1)));
      return keep(`\n${fence}${language}\n${body.replace(/^\n|\n$/g, "")}\n${fence}\n`);
    })
    .replace(/\{\{([^}\n]+)\}\}/g, (_, body: string) => keep(`\`${body}\``))
    .replace(/^bq\. +/gm, "> ")
    .replace(/^([*#-]+) +/gm, (_, marks: string) => `${"   ".repeat(marks.length - 1)}${marks.endsWith("#") ? "1." : "-"} `)
    .replace(/^h([1-6])\. +/gm, (_, level) => `${"#".repeat(Number(level))} `)
    .replace(/\[([^\]|\n]+)\|((?:https?:|mailto:)[^\]|\s]+)(?:\|[^\]\n]*)?\]/g, "[$1]($2)")
    .replace(/\[(https?:[^\]|\s]+)\]/g, "<$1>")
    .replace(/(^|[\s(])\*(?=\S)([^*\n]*\S)\*(?=$|[\s.,;:!?)])/gm, "$1**$2**")
    .replace(/\{(?:color|quote|panel)(?::[^}]*)?\}/g, "")
    .replace(/\u0000(\d+)\u0000/g, (_, at) => code[Number(at)]);
}
