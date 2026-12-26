import { ApiError, errorText, jsonFetch } from "../api";
import { relTime } from "../components/SidebarThread";
import type { DiffFileEntry, Thread } from "../types";

export type CheckState = "passed" | "failed" | "running" | "waiting" | "cancelled" | "skipped";

export interface PullRequestCheck {
  id: string;
  name: string;
  state: CheckState;
  note: string;
  url: string | null;
  required: boolean;
  started_at: string | null;
  finished_at: string | null;
  can_rerun: boolean;
}

export interface PullRequestComment {
  id: string;
  author: string;
  bot: boolean;
  body: string;
  created_at: string;
  url: string;
  verdict?: "approved" | "changes_requested" | "commented" | "dismissed";
}

/** Comments about one place in the code. */
export interface CommentThread {
  id: string;
  path: string;
  /** The first line, when it is about more than one. */
  from: number | null;
  line: number | null;
  old_side: boolean;
  resolved: boolean;
  outdated: boolean;
  can_reply: boolean;
  can_resolve: boolean;
  code: string;
  comments: PullRequestComment[];
}

export type MergeMethod = "squash" | "merge" | "rebase";
export type PullRequestStatus =
  | "merged"
  | "closed"
  | "conflicts"
  | "failed"
  | "changes_requested"
  | "draft"
  | "queued"
  | "running"
  | "ready"
  | "waiting";

export interface PullRequest {
  url: string;
  number: number;
  title: string;
  body: string;
  author: string;
  created_at: string;
  stage: "open" | "merged" | "closed";
  ended_at: string | null;
  ended_by: string | null;
  draft: boolean;
  base: string;
  branch: string;
  branch_repo: string | null;
  branch_exists: boolean;
  from_fork: boolean;
  /** The commit everything here is about. */
  head: string;
  commits: number;
  additions: number;
  deletions: number;
  changed_files: number;
  checks: PullRequestCheck[];
  /** Null while the host is still working it out. */
  conflicts: boolean | null;
  behind: boolean;
  can_merge_now: boolean;
  /** What the repository's rules still ask for, a sentence each. */
  missing: { what: "ready" | "conflicts" | "changes" | "approval" | "checks" | "answers" | "update" | "rule"; text: string }[];
  methods: MergeMethod[];
  auto_merge_allowed: boolean;
  auto_merge: MergeMethod | null;
  queue: boolean;
  in_queue: boolean;
  reviewers: string[];
  reviews: PullRequestComment[];
  comments: PullRequestComment[];
  threads: CommentThread[];
  older_comments: number;
  viewer: string;
  is_mine: boolean;
  can_edit: boolean;
  can_write: boolean;
  status: PullRequestStatus;
}

export interface PullRequestWatch {
  since: string;
  wakes: number;
  problem: string | null;
  merge: { method: MergeMethod; head: string } | null;
}

/** A pull request that belongs to a thread. */
export interface PullRequestLink {
  thread_id: string;
  url: string;
  number: number;
  title: string;
  status: PullRequestStatus;
  watch: PullRequestWatch | null;
}

export interface Issue {
  url: string;
  number: number;
  title: string;
  body: string;
  author: string;
  created_at: string;
  open: boolean;
  labels: string[];
  comments: PullRequestComment[];
  older_comments: number;
}

export interface ListedRow {
  url: string;
  number: number;
  issue: boolean;
  title: string;
  author: string;
  updated_at: string;
  labels: string[];
  comments: number;
  draft: boolean;
  checks: CheckState | null;
  review: "approved" | "changes_requested" | "review_required" | null;
  branch: string | null;
}

export type Which = "pulls" | "issues" | "all";
export type Narrow = "none" | "mine" | "review_requested" | "failing";

export type PullRequestAction =
  | { kind: "comment"; body: string }
  | { kind: "reply"; thread: string; body: string }
  | { kind: "resolve"; thread: string; resolved: boolean }
  | {
      kind: "review";
      verdict: "comment" | "approve" | "request_changes";
      body: string;
      comments: { path: string; from?: number; line: number; old_side: boolean; body: string }[];
      head: string;
    }
  | { kind: "reviewers"; login: string; wanted: boolean }
  | { kind: "draft"; draft: boolean }
  | { kind: "merge"; method: MergeMethod; head: string; when_ready: boolean }
  | { kind: "stop_auto_merge" }
  | { kind: "update_branch"; head: string }
  | { kind: "rerun"; check: string }
  | { kind: "close"; closed: boolean }
  | { kind: "delete_branch" };

/** Why GitHub, GitLab, or the tool that talks to it, said no. */
export interface HostProblem {
  text: string;
  kind: "no_tool" | "signed_out" | "no_remote" | "other_host" | "not_found" | "refused" | "rate_limited" | "offline" | "moved" | null;
  retryAt: string | null;
  command: string | null;
}

export function problemOf(err: unknown): HostProblem {
  const body = (err instanceof ApiError ? err.body : null) as { kind?: HostProblem["kind"]; retry_at?: string; command?: string } | null;
  return { text: errorText(err), kind: body?.kind ?? null, retryAt: body?.retry_at ?? null, command: body?.command ?? null };
}

const query = (values: Record<string, string>) => new URLSearchParams(values).toString();
const post = <T>(url: string, body: unknown) => jsonFetch<T>(url, { method: "POST", body: JSON.stringify(body) });

export const pullRequests = {
  read: (url: string, fresh = false) => jsonFetch<PullRequest>(`/api/pull-requests?${query({ url, fresh: String(fresh) })}`),
  files: (url: string) => jsonFetch<{ files: DiffFileEntry[] }>(`/api/pull-requests/files?${query({ url })}`),
  log: (url: string, check: string) => jsonFetch<{ log: string }>(`/api/pull-requests/log?${query({ url, check })}`),
  people: (url: string, q: string) => jsonFetch<{ people: string[] }>(`/api/pull-requests/people?${query({ url, q })}`),
  issue: (url: string) => jsonFetch<Issue>(`/api/pull-requests/issue?${query({ url })}`),
  act: (url: string, action: PullRequestAction) => post<PullRequest & { review_note?: string }>("/api/pull-requests/act", { url, action }),
  ofThread: (threadId: string, look: boolean) =>
    jsonFetch<{ links: PullRequestLink[]; of_branch: PullRequestLink | null }>(`/api/threads/${threadId}/pull-requests?look=${look}`),
  link: (threadId: string, url: string) => post<{ url: string }>(`/api/threads/${threadId}/pull-requests`, { url }),
  unlink: (threadId: string, url: string) => jsonFetch(`/api/threads/${threadId}/pull-requests?${query({ url })}`, { method: "DELETE" }),
  ask: (threadId: string, url: string, task: "checks" | "comments" | "conflicts") =>
    post<{ queued: boolean }>(`/api/threads/${threadId}/pull-requests/ask`, { url, task }),
  watch: (threadId: string, url: string, on: boolean, merge: PullRequestWatch["merge"] = null) =>
    post<{ link: PullRequestLink | null }>(`/api/threads/${threadId}/pull-requests/watch`, { url, on, merge }),
  list: (projectId: string, which: Which, narrow: Narrow, q: string) =>
    jsonFetch<{ repository: string; account: string | null; rows: ListedRow[] }>(
      `/api/projects/${projectId}/pull-requests?${query({ which, narrow, q })}`,
    ),
  workOn: (projectId: string, url: string) => post<{ thread: Thread }>(`/api/projects/${projectId}/pull-requests/work-on`, { url }),
};

/** The state in words, and its colour. */
export const STATUS_WORDS: Record<PullRequestStatus, { label: string; tone: string }> = {
  merged: { label: "Merged", tone: "var(--status-input)" },
  closed: { label: "Closed", tone: "var(--fg-subtle)" },
  conflicts: { label: "Conflicts", tone: "var(--danger)" },
  failed: { label: "Checks failed", tone: "var(--danger)" },
  changes_requested: { label: "Changes requested", tone: "var(--warning)" },
  draft: { label: "Draft", tone: "var(--fg-subtle)" },
  queued: { label: "Waiting to merge", tone: "var(--accent)" },
  running: { label: "Checks running", tone: "var(--accent)" },
  ready: { label: "Ready to merge", tone: "var(--success)" },
  waiting: { label: "Not ready to merge yet", tone: "var(--fg-muted)" },
};

export const METHOD_WORDS: Record<MergeMethod, { label: string; hint: string }> = {
  squash: { label: "Squash and merge", hint: "All its commits become one" },
  merge: { label: "Merge", hint: "Keeps every commit and adds one for the merge" },
  rebase: { label: "Rebase and merge", hint: "Puts its commits on top, one by one" },
};

/** The site a pull request or an issue is on. Only GitLab has `/-/` in its addresses. */
export const siteOf = (url: string) => (url.includes("/-/") ? "GitLab" : "GitHub");
/** Its changes there. */
export const filesAt = (url: string) => `${url}/${siteOf(url) === "GitLab" ? "diffs" : "files"}`;

export const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

/** Comments in the code that wait for an answer: open, and the last word isn't the person's own. */
export const waitingThreads = (pull: PullRequest) =>
  pull.threads.filter((thread) => !thread.resolved && thread.comments.at(-1)?.author !== pull.viewer);

/** Who asks for changes and hasn't said otherwise since. */
export function asksForChanges(pull: PullRequest): string[] {
  const last = new Map<string, string>();
  for (const { author, verdict } of pull.reviews) if (verdict && verdict !== "commented") last.set(author, verdict);
  return [...last].filter(([, verdict]) => verdict === "changes_requested").map(([author]) => author);
}

export function ago(raw: string): string {
  const time = relTime(raw, Date.now());
  return time === "now" ? "just now" : `${time} ago`;
}

export interface ToOpen {
  projectId?: string;
  threadId?: string;
  /** Without one, the list of the project opens. */
  url?: string;
  tab?: ListTab;
}

export type ListTab = "pulls" | "issues" | "linear";

/** The pull request picked for the side panel, and where: in a thread, or in a project with none open. */
export interface PickedPull {
  url: string;
  projectId: string | null;
  threadId: string | null;
}

/** The address of the picked one, only where it was picked. */
export function pickedPullIn(picked: PickedPull | null, projectId: string | null, threadId: string | null): string | null {
  return picked?.projectId === projectId && picked.threadId === threadId ? picked.url : null;
}

/** Opens a pull request in the side panel, or the list of a project. From anywhere in the page. */
export function openPullRequest(what: ToOpen) {
  window.dispatchEvent(new CustomEvent<ToOpen>("nb-open-pull-request", { detail: what }));
}
