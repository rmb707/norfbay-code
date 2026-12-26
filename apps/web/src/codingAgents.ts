import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { errorText, jsonFetch } from "./api";
import type { AgentMode, Thread } from "./types";

export interface SignInWay {
  id: string;
  name: string;
  description: string;
  /** `agent` does it alone, `terminal` asks in a terminal, `key` wants values for `keys`. */
  kind: "agent" | "terminal" | "key";
  args: string[];
  /** The arguments take the place of the usual ones. */
  instead: boolean;
  keys: { name: string; label: string; secret: boolean; optional: boolean }[];
}

export interface AgentCommand {
  name: string;
  description: string;
  hint: string;
}

export interface AgentSetting {
  id: string;
  name: string;
  description: string;
  category: string;
  current: string | boolean;
  /** Empty for one that is on or off. */
  values: { value: string; name: string; description: string }[];
}

export interface AddedAgent {
  command: string;
  program: string;
  env: Record<string, string>;
  /** Variables whose values stay on the computer. */
  secrets: string[];
  installed: string;
  choices: Record<string, string | boolean>;
  default_model: string;
  said: {
    version: string;
    signed_in: boolean | null;
    problem: string;
    sign_ins: SignInWay[];
    can_sign_out: boolean;
    models: { id: string; name: string }[];
    model: string;
    commands: AgentCommand[];
    settings: AgentSetting[];
  };
}

export interface PastConversation {
  id: string;
  title: string;
  updated_at: string | null;
  /** The thread it already is here. */
  thread_id: string | null;
}

export interface AgentJob {
  doing: "installing" | "checking" | "signing_in" | "signing_out";
  progress: { done: number; total: number | null } | null;
  link: string | null;
  terminal: boolean;
  error: string | null;
}

export interface CodingAgent {
  id: string;
  name: string;
  description: string;
  homepage: string | null;
  license: string;
  version: string;
  logo: boolean;
  built_in: { provider_id: string; installed: boolean; install: string | null; sign_in: string | null } | null;
  found: string | null;
  install: { command: string; needs: { name: string; page: string } | null; update: boolean } | null;
  added: AddedAgent | null;
  job: AgentJob | null;
}

export interface AgentEdit {
  name?: string;
  command?: string;
  variables?: { name: string; value: string | null; secret: boolean }[];
  choices?: Record<string, string | boolean>;
  default_model?: string;
}

const PATH = "/api/coding-agents";
const send = (method: string, path: string, body?: object) =>
  jsonFetch<{ id: string }>(PATH + path, { method, body: body && JSON.stringify(body) });
const of = (id: string, what = "") => `/${encodeURIComponent(id)}${what}`;

export const agentsApi = {
  add: (agent: AgentEdit & { listed?: string }) => send("POST", "", agent),
  edit: (id: string, change: AgentEdit) => send("PUT", of(id), change),
  remove: (id: string) => send("DELETE", of(id)),
  install: (id: string) => send("POST", of(id, "/install")),
  check: (id: string) => send("POST", of(id, "/check")),
  signIn: (id: string, method: string, values: Record<string, string>) => send("POST", of(id, "/sign-in"), { method, values }),
  signOut: (id: string) => send("POST", of(id, "/sign-out")),
  /** Runs the maker's own command in a terminal on the page. The id is that of the provider. */
  setUp: (id: string, step: "install" | "sign_in") => send("POST", of(id, "/set-up"), { step }),
  job: (id: string) => jsonFetch<{ job: AgentJob | null }>(PATH + of(id, "/job")),
  /** Stops what is being done, or puts away why it failed. */
  stop: (id: string) => send("DELETE", of(id, "/job")),
  refresh: () => send("POST", "/refresh"),
  commands: (id: string) => jsonFetch<{ commands: AgentCommand[] }>(PATH + of(id, "/commands")),
  /** Its custom agents in this project. Asking starts the agent, which takes some seconds. */
  customAgents: (id: string, projectId: string, threadId: string | null) =>
    jsonFetch<{ agents: AgentMode[] }>(PATH + of(id, `/custom-agents?${new URLSearchParams({ project_id: projectId, ...(threadId ? { thread_id: threadId } : {}) })}`)),
  /** What someone asked it in this project outside NB Code. Null when it doesn't tell. */
  conversations: (id: string, projectId: string) =>
    jsonFetch<{ conversations: PastConversation[] | null }>(PATH + of(id, `/conversations?${new URLSearchParams({ project_id: projectId })}`)),
  openConversation: (id: string, projectId: string, { id: conversation, title }: PastConversation) =>
    jsonFetch<{ thread: Thread }>(PATH + of(id, "/conversations/open"), { method: "POST", body: JSON.stringify({ project_id: projectId, conversation, title }) }),
  signedIn: () => jsonFetch<{ signed_in: SignedIn }>(`${PATH}/signed-in`),
};

export const logoOf = (id: string) => PATH + of(id, "/logo");

/** What the window about agents shows: one of them by its id, "" for the whole list, null when it is closed. */
let shown: string | null = null;
const watching = new Set<() => void>();

export function openAgents(id: string | null = "") {
  shown = id;
  for (const tell of watching) tell();
}

export const useShownAgent = () =>
  useSyncExternalStore(
    (tell) => {
      watching.add(tell);
      return () => watching.delete(tell);
    },
    () => shown,
  );

type AgentList = {
  agents: CodingAgent[];
  /** Whether a newer list could not be had. Null while it is being asked for. */
  out_of_reach: boolean | null;
};
/** From the last time, so the window opens with its list in place. */
let known: AgentList | null = null;

/** By provider. Null when an agent doesn't say. */
export type SignedIn = Record<string, boolean | null>;

let lastSignedIn: SignedIn = {};

/** Which agents are signed in. What they said last until they have answered again. */
export function useSignedIn() {
  const [signedIn, setSignedIn] = useState(lastSignedIn);
  useEffect(() => {
    agentsApi.signedIn().then((answer) => setSignedIn((lastSignedIn = answer.signed_in)), () => {});
  }, []);
  return signedIn;
}

export const isBusy = (agent: CodingAgent) => !!agent.job && !agent.job.error;

/** All agents, kept up to date while something is being done with one of them or a newer list is on its way. */
export function useCodingAgents(onChanged: () => void) {
  const [list, setList] = useState(known);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try {
      known = await jsonFetch<AgentList>(PATH);
      setList(known);
      setError("");
    } catch (e) {
      setError(errorText(e));
    }
  }, []);
  useEffect(() => void load(), [load]);

  const busy = list?.agents.some(isBusy) ?? false;
  const waiting = busy || list?.out_of_reach === null;
  useEffect(() => {
    if (!waiting) return;
    const timer = window.setInterval(load, 600);
    return () => window.clearInterval(timer);
  }, [waiting, load]);
  useEffect(() => {
    if (busy) return onChanged;
  }, [busy]);
  return { list, error, load };
}

/** The commands an agent brings, asked for when the menu opens: they can depend on the project. */
export function useAgentCommands(provider: { id: string; driver: string } | undefined, open: boolean) {
  const id = provider?.driver === "acp_agent" ? provider.id : null;
  const [found, setFound] = useState<{ id: string; commands: AgentCommand[] } | null>(null);
  useEffect(() => {
    if (id && open) agentsApi.commands(id).then(({ commands }) => setFound({ id, commands }), () => {});
  }, [id, open]);
  return found && found.id === id ? found.commands : NONE;
}
const NONE: AgentCommand[] = [];

export interface CustomAgents {
  /** Null until they are known. */
  agents: AgentMode[] | null;
  error: string;
}
/** From the last time in each place, so the menu has them at once. */
const customAgents = new Map<string, CustomAgents>();

/** The custom agents to choose from in this thread, asked for when a menu opens. Undefined for an agent without any. */
export function useCustomAgents(has: boolean, providerId: string, projectId: string | null, threadId: string | null) {
  const place = has && projectId ? [providerId, projectId, threadId].join("\n") : null;
  const [, render] = useState(0);
  const ask = useCallback(() => {
    if (!place || !projectId) return;
    const before = customAgents.get(place)?.agents ?? null;
    if (!customAgents.has(place)) customAgents.set(place, { agents: null, error: "" });
    const keep = (now: CustomAgents) => {
      customAgents.set(place, now);
      render((n) => n + 1);
    };
    agentsApi.customAgents(providerId, projectId, threadId).then(
      ({ agents }) => keep({ agents, error: "" }),
      (e) => keep({ agents: before, error: errorText(e) }),
    );
  }, [place, providerId, projectId, threadId]);
  return { custom: place ? (customAgents.get(place) ?? { agents: null, error: "" }) : undefined, askForCustomAgents: ask };
}

/** Opens the conversations someone had with agents outside NB Code. From anywhere in the page. */
export const openPastConversations = (projectId: string) =>
  window.dispatchEvent(new CustomEvent<string>("nb-open-past-conversations", { detail: projectId }));
