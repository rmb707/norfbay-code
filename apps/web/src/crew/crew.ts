import { useSyncExternalStore } from "react";
import { jsonFetch } from "../api";
import type { Draft } from "../composer/drafts";
import { changeDraft } from "../composer/useDraft";

/** What an agent may do, whatever its job says. */
export type Hands = "look" | "change" | "screens";
/** What the app looks at after each task to see that the work was done. */
export type Proof = "checks" | "works" | "failed_first" | "faster" | "picture" | "sources" | "disproved";

/** Who an agent is. Its answers keep this, so they still have a name when the agent is gone. */
export interface AgentName {
  id: string;
  name: string;
}

/** An agent with a name and one job. Seven come with the app, and the person makes others. */
export interface CrewMember extends AgentName {
  /** Its job in a few words. */
  does: string;
  /** What it owns and what good looks like, in the person's words. Empty while it follows the page it came with. */
  job: string;
  /** What it is told of its job: `job`, or the page it came with. */
  page: string;
  /** The job it came with. */
  like?: string | null;
  hands: Hands;
  proof?: Proof | null;
  /** Without these it uses the model of the thread. */
  provider_id?: string | null;
  model?: string | null;
  effort?: string | null;
  /** A command that has to pass before its work counts as done. */
  check?: string | null;
  /** Whether it keeps lessons from its work. */
  learns: boolean;
  /** The only project it is offered in. */
  project_id?: string | null;
  /** It came with the app, and nobody has called or changed it yet. */
  ready: boolean;
  /** The newest first. */
  tasks: CrewTask[];
  lessons: Lesson[];
}

/** What an agent keeps from work that was checked. It is told the one that fits its next task best. */
export interface Lesson {
  id: string;
  when: string;
  place: string;
  why: string;
  do: string;
  /** How that was checked. */
  shown_by: string;
}

/** What a form for an agent is filled with. */
export type Filled = Partial<Omit<CrewMember, "id" | "ready" | "tasks" | "lessons">>;

/** An agent the person hasn't agreed to yet: another agent suggests it, or they are trying it out. */
export interface CrewDraft {
  member: CrewMember;
  /** The agent it would change. */
  changes?: string | null;
  thread_id?: string | null;
}

/** An agent that another program keeps in a file on this computer. */
export interface FoundAgent {
  member: Filled & { name: string };
  /** The project's title, or `you`. */
  whose: string;
  file: string;
}

export interface CrewTask {
  lane_id: string;
  status: string;
}

const post = <T,>(path: string, body: object = {}) => jsonFetch<T>(`/api/crew${path}`, { method: "POST", body: JSON.stringify(body) });

export const crewApi = {
  list: () => jsonFetch<Everyone>("/api/crew"),
  /** With the `draft` it was, if it was one. */
  save: (member: Partial<CrewMember> & { draft?: string }) => post<{ member: CrewMember }>("", member),
  remove: (id: string) => jsonFetch<{ ok: boolean }>(`/api/crew/${id}`, { method: "DELETE" }),
  bringBack: (id: string) => post<{ ok: boolean }>(`/${id}/back`),
  /** Has the model of the thread write a whole agent from a sentence. */
  describe: (wish: { what: string; project_id: string; thread_id?: string | null }) => post<{ member: Filled; written_by: string }>("/describe", wish),
  found: (projectId?: string) => jsonFetch<{ found: FoundAgent[] }>(`/api/crew/found${projectId ? `?project_id=${encodeURIComponent(projectId)}` : ""}`),
  read: (text: string, file: string) => post<{ member: Filled }>("/read", { text, file }),
  saveDraft: (draft: Partial<CrewMember> & { draft?: string; thread_id?: string }) => post<{ draft: CrewMember }>("/drafts", draft),
  tryDraft: (id: string, threadId: string, task: string) => post<{ ok: boolean }>(`/drafts/${id}/try`, { thread_id: threadId, task }),
  /** The agent as a file that other programs can read. */
  file: async (id: string) => {
    const answer = await fetch(`/api/crew/${id}/file`);
    if (!answer.ok) throw new Error("The file could not be made. Try again.");
    return answer.text();
  },
  throwAway: (id: string) => jsonFetch<{ ok: boolean }>(`/api/crew/drafts/${id}`, { method: "DELETE" }),
  forget: (lessonId: string) => jsonFetch<{ ok: boolean }>(`/api/crew/lessons/${lessonId}`, { method: "DELETE" }),
};

interface Everyone {
  crew: CrewMember[];
  drafts: CrewDraft[];
  /** Those that came with the app and were taken out. */
  away: AgentName[];
}

let everyone: Everyone = { crew: [], drafts: [], away: [] };
const listeners = new Set<() => void>();
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

const tellAll = () => listeners.forEach((tell) => tell());

let loading: Promise<void> | null = null;
let again = false;

/** Reads the crew anew. Calls while it is being read end in one more read. */
export function loadCrew(): Promise<void> {
  again = loading !== null;
  loading ??= crewApi
    .list()
    .then((answer) => {
      everyone = answer;
      tellAll();
    })
    .finally(() => {
      loading = null;
      if (again) void loadCrew().catch(() => {});
    });
  return loading;
}

let soon: number | undefined;
/** A helper moved on. The crew is only read anew when a task of it began or ended. */
export function crewMovedOn({ lane_id, status }: { lane_id?: string; status?: string }): void {
  const known = [...everyone.crew, ...everyone.drafts.map(({ member }) => member)].flatMap(({ tasks }) => tasks).find((task) => task.lane_id === lane_id);
  if (known?.status === status) return;
  // It can be one of a helper without a name, which changes nothing here. Only the daemon knows.
  if (known || !isKnownStranger(lane_id, status)) soon ??= window.setTimeout(() => ((soon = undefined), void loadCrew().catch(() => {})), 500);
}

/** Helpers that belong to nobody here, by the last thing they did. */
const strangers = new Map<string, string>();
const MAX_STRANGERS = 1000;
function isKnownStranger(laneId = "", status = "") {
  const known = strangers.get(laneId) === status;
  strangers.delete(laneId);
  strangers.set(laneId, status);
  if (strangers.size > MAX_STRANGERS) {
    const oldest = strangers.keys().next().value;
    if (oldest !== undefined) strangers.delete(oldest);
  }
  return known;
}

export const crewNow = () => everyone.crew;
export const useCrew = () => useSyncExternalStore(subscribe, crewNow);
export const useDrafts = () => useSyncExternalStore(subscribe, () => everyone.drafts);
export const useAway = () => useSyncExternalStore(subscribe, () => everyone.away);

/** What the form for agents shows: an agent to change, a draft, something to begin with, or nothing for a new one. */
export interface CrewFormStart {
  member?: CrewMember;
  draft?: CrewDraft;
  filled?: Filled;
}

let form: CrewFormStart | null = null;
export function showCrewForm(start: CrewFormStart | null): void {
  form = start;
  tellAll();
}
export const useCrewForm = () => useSyncExternalStore(subscribe, () => form);

export const isOffered = (member: CrewMember, projectId?: string | null) => !member.project_id || member.project_id === projectId;

/** Whether a task or any other helper is still going on. */
export const isAtWork = ({ status }: { status: string }) => status === "running" || status === "queued" || status === "awaiting_approval";

const LINK = "nb-agent://";
export const crewIdIn = (href: string) => (href.startsWith(LINK) ? href.slice(LINK.length) : null);
export const mentionOf = ({ id, name }: AgentName) => ({ label: name, href: LINK + id });
/** A message that does nothing but call someone. */
export const callOf = ({ id, name }: AgentName) => `[@${name}](${LINK}${id})`;

/** What `/name` means already: commands, saved prompts and skills. They come before an agent of that name. Null until they are known. */
let commands: Set<string> | null = null;
export const setCommandNames = (names: string[]) => void (commands = new Set(names.map((name) => name.toLowerCase())));

/** What to type to call an agent. */
export const commandOf = ({ name }: AgentName) => (commands?.has(name) === false ? `/${name}` : `@${name}`);

/** Words after a `/name` that make it the subject of a sentence, as in "/build is missing from .gitignore". The daemon has the same. */
const SAYS_SOMETHING_OF_IT =
  /^\s+(?:is|isn['’]?t|are|aren['’]t|was|wasn['’]t|were|has|hasn['’]t|had|does|doesn['’]?t|did|didn['’]t|can|can['’]t|cannot|should|shouldn['’]t|will|won['’]t|returns|returned|gives|shows|throws|fails|failed|works|worked|needs|takes|folder|directory)(?![\p{L}\p{N}_'’-])/iu;

/** A question to the agent all the same: "/review can you look", "/review is this right". Where it could be both, the question mark tells. */
const CAN = "(?:is|are|was|were|can|should|will)(?:n['’]?t)?|can['’]t|won['’]t";
const HAS = "(?:has|had|does|did)(?:n['’]?t)?";
const THIS = "it|this|that|these|those";
const ASKS_IT = new RegExp(
  `^\\s+(?:(?:${CAN}|${HAS})\\s+(?:you|we|i|they|he|she|someone|anyone)|(?:${CAN})\\s+(?:${THIS})|` +
    `(?:${CAN}|${HAS})\\s+(?:${THIS}|there|the|my|our|your|an?|any|all|each|every|both)(?=\\s(?:[^?\\n.!]|[.!](?! ))*\\?))(?![\\p{L}\\p{N}_'’-])`,
  "iu",
);

const CALL = /^(?:\[@[^\]\n]+\]\(nb-agent:\/\/([^)\s]+)\)|([@/])([\p{L}\p{N}_-]+)(?![\p{L}\p{N}_-]|[/.]\S))/u;
function callAt(text: string, isCall: boolean) {
  const [whole, id, sign, typed] = CALL.exec(text) ?? [];
  const name = typed?.toLowerCase();
  // While nobody knows whether it is a command, the daemon says who answers.
  const after = text.slice(whole?.length);
  const isSomethingElse = !isCall && sign === "/" && (commands?.has(name) !== false || (SAYS_SOMETHING_OF_IT.test(after) && !ASKS_IT.test(after)));
  const member = whole && !isSomethingElse && everyone.crew.find((one) => (id ? one.id === id : one.name === name));
  return member ? { member, length: whole.length } : null;
}

const SPAWN = /^\s*\/spawn(?:\s+|$)/;
/** Who gets a task that names nobody. */
const ANYONE = "build";

/** The calls a message begins with: who is called, and where in the text. `isCall` when the daemon has said that it is one. */
function callsIn(message: string, isCall = false) {
  const calls: { member: CrewMember; from: number; to: number }[] = [];
  let at = SPAWN.exec(message)?.[0].length ?? 0;
  for (;;) {
    const from = at + (calls.length ? /^[\s,]*(?:and )?/ : /^\s*/).exec(message.slice(at))![0].length;
    const call = callAt(message.slice(from), isCall);
    if (!call) return calls;
    at = from + call.length;
    calls.push({ member: call.member, from, to: at });
  }
}

/** Who answers a message instead of the thread's own agent. The daemon decides; this is to show it at once. */
export function calledIn(message: string): CrewMember[] {
  const called = callsIn(message).map(({ member }) => member);
  if (called.length > 0 || !SPAWN.test(message)) return [...new Set(called)];
  const first = /^[\p{L}\p{N}_-]*/u.exec(message.replace(SPAWN, ""))![0].toLowerCase();
  const { crew } = everyone;
  const member = crew.find((one) => one.name === first) ?? crew.find((one) => one.name === ANYONE) ?? crew[0];
  return member ? [member] : [];
}

export const callsCrew = (message: string) => calledIn(message).length > 0;

/** The message with the agents it begins with as links. A typed name is the same call as a picked one, and links stay right when the name changes. */
export const linkCalls = (message: string, isCall = false) =>
  callsIn(message, isCall).reduceRight((text, { member, from, to }) => text.slice(0, from) + callOf(member) + text.slice(to), message);

/** Puts an agent in front of what is being written, which is then a task for it. */
export function callInto(draftKey: string, member: AgentName): void {
  const mention = mentionOf(member);
  changeDraft(draftKey, (draft: Draft) => {
    const text = draft.text.trimStart();
    return {
      ...draft,
      text: text.startsWith(`@${mention.label}`) ? draft.text : `@${mention.label} ${text}`,
      mentions: [...draft.mentions.filter(({ label }) => label !== mention.label), mention],
    };
  });
}
