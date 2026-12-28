import { jsonFetch } from "../api";
import { relTime } from "../components/SidebarThread";
import type { Project } from "../types";

export type RunStatus = "waiting" | "running" | "ok" | "failed" | "stopped" | "skipped";

/** The last run of an action in one checkout. Running it again replaces it. */
export interface ActionRun {
  /** Also names its terminal tab. */
  id: string;
  /** Names this one run. The next run of the action has another. */
  execution: string;
  /** NB Code ended while it ran, so nobody knows how far it came. */
  interrupted: boolean;
  project_id: string;
  /** The thread whose separate copy it runs in. Null in the project folder. */
  thread_id: string | null;
  action: string;
  name: string;
  command: string;
  root: string;
  status: RunStatus;
  exit_code: number | null;
  url: string | null;
  /** Missing in events. */
  output?: string;
  started_at: string;
  ended_at: string | null;
}

export interface ProjectAction {
  id: string;
  name: string;
  command: string;
  folder: string;
  url: string | null;
  /** What the script or recipe behind the command does. */
  runs: string | null;
  from: string;
  /** Names everything shown here. Sending it back is how the owner agrees. */
  digest: string;
  agreed: boolean;
  run: ActionRun | null;
}

export type ProjectSettings = Pick<Project, "default_provider" | "default_model" | "default_effort" | "autonomy_policy">;

export interface ActionList {
  root: string;
  thread_id: string | null;
  /** Someone who can't write to the repository wrote the files here. */
  from_outside: boolean;
  file: "nb.json" | "t3.json" | null;
  problem: string | null;
  /** The agent and supervision the file names, when the project has others. */
  suggests: ProjectSettings | null;
  version: string | null;
  copy: string[];
  actions: ProjectAction[];
  /** Found in the project, but not in its file. */
  suggested: ProjectAction[];
  /** Runs of this project that belong to none of the actions here. */
  elsewhere: ActionRun[];
}

export interface EditedAction {
  id: string;
  name: string;
  command: string;
  folder: string;
  url: string;
}

const send = (method: string, body: object) => ({ method, body: JSON.stringify(body) });

export const projectActions = {
  list: (projectId: string, threadId: string | null) =>
    jsonFetch<ActionList>(`/api/projects/${projectId}/actions${threadId ? `?thread_id=${encodeURIComponent(threadId)}` : ""}`),
  /** `shown` is the run on this page, which the new one replaces. When there is another by now, that is the answer. */
  run: (projectId: string, threadId: string | null, action: string, shown: ActionRun | null, digest?: string) =>
    jsonFetch<{ run: ActionRun }>(
      `/api/projects/${projectId}/actions/run`,
      send("POST", { thread_id: threadId, action, instead_of: shown?.execution ?? "", digest }),
    ),
  save: (projectId: string, threadId: string | null, version: string | null, actions: EditedAction[], copy: string[]) =>
    jsonFetch<ActionList>(`/api/projects/${projectId}/actions/file`, send("PUT", { thread_id: threadId, version, actions, copy })),
  read: (runId: string) => jsonFetch<{ run: ActionRun }>(`/api/action-runs/${runId}`),
  stop: (runId: string) => jsonFetch<{ run: ActionRun }>(`/api/action-runs/${runId}/stop`, { method: "POST" }),
};

export interface ProjectKey {
  env_var: string;
  /** False when its value isn't on this computer any more. */
  saved: boolean;
}

const keysOf = (projectId: string) => `/api/projects/${encodeURIComponent(projectId)}/keys`;

export const projectKeys = {
  list: (projectId: string) => jsonFetch<{ keys: ProjectKey[] }>(keysOf(projectId)),
  add: (projectId: string, env_var: string, value: string) =>
    jsonFetch<{ keys: ProjectKey[] }>(keysOf(projectId), send("POST", { env_var, value })),
  remove: (projectId: string, name: string) =>
    jsonFetch<{ keys: ProjectKey[] }>(`${keysOf(projectId)}/${encodeURIComponent(name)}`, { method: "DELETE" }),
};

/** `action` is opened with what it does, to agree to it. With `stay` its output isn't brought up, because the page
 *  shows how it goes. */
export interface ToOpen {
  projectId: string;
  threadId: string | null;
  action?: string;
  stay?: boolean;
}

const tell = <T>(name: string, detail: T) => void window.dispatchEvent(new CustomEvent(name, { detail }));

export const openActions = (detail: ToOpen) => tell("nb-open-actions", detail);

/** Runs that someone started on this page, who wants to hear how they go. */
export const startedHere = new Set<string>();
let wanted: string | null = null;

/** Shows the terminal tab of a run. The terminal may still have to load: it asks for it with `takeWantedTab`. */
export function showOutput(run: ActionRun) {
  wanted = run.id;
  tell("nb-show-action-output", run);
}

export function takeWantedTab(): string | null {
  const id = wanted;
  wanted = null;
  return id;
}

export const openAddress = (url: string) => tell("nb-open-address", url);

/** Runs it and shows its output. One the owner hasn't agreed to is shown to them first. */
export async function runAction(projectId: string, threadId: string | null, action: ProjectAction) {
  if (!action.agreed) return openActions({ projectId, threadId, action: action.id });
  const { run } = await projectActions.run(projectId, threadId, action.id, action.run);
  startedHere.add(run.id);
  showOutput(run);
}

export const isActionTab = (tabId: string) => tabId.startsWith("action-");

/** `localhost:3000` for the address of a server on this computer. */
export function shortAddress(url: string): string {
  return url.replace(/^https?:\/\//, "").replace(/\/$/, "");
}

export function describeRun(run: ActionRun): string {
  const ago = run.ended_at ? relTime(run.ended_at, Date.now()) : "";
  const when = !ago ? "" : ago === "now" ? " just now" : ` ${ago} ago`;
  switch (run.status) {
    case "waiting":
      return "Hasn't run yet";
    case "running":
      return run.url ? `Running at ${shortAddress(run.url)}` : "Running";
    case "ok":
      return `Finished${when}`;
    case "failed":
      return `Failed with code ${run.exit_code ?? "unknown"}${when}`;
    case "stopped":
      return run.interrupted ? "Interrupted" : `Stopped${when}`;
    case "skipped":
      return "Skipped";
  }
}

export const RUN_COLOR: Record<RunStatus, string> = {
  waiting: "var(--fg-subtle)",
  running: "var(--accent)",
  ok: "var(--success)",
  failed: "var(--danger)",
  stopped: "var(--fg-subtle)",
  skipped: "var(--fg-subtle)",
};
