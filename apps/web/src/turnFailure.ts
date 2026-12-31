import type { AgentName, Lesson } from "./crew/crew";
import type { WorkNote, WorkToolStep } from "./workLog";
import type { Guidance, PlanStepEntry, TurnMode } from "./types";

export type TurnCause =
  | "overloaded" | "rate_limit" | "usage_limit" | "spending_limit" | "sign_in" | "model_unavailable" | "context_full" | "network" | "cut_off" | "no_machine" | "project_settings" | "makes_room" | "app_closed" | "connection_lost" | "place" | "unknown";

export interface TurnFailure {
  cause: TurnCause;
  /** One plain sentence. */
  reason: string;
  /** What the provider said, word for word. */
  detail: string;
}

/** What the page can open to solve a failed turn. */
export type TurnFix = "providers" | "compact" | "model" | "usage" | "changes";

/** One thing that was looked at after an agent's work. */
export interface Checked {
  what: string;
  /** Null when it could not be told. */
  ok: boolean | null;
  detail?: string;
  /** The detail is what someone wrote, and not what a command printed. */
  words?: boolean;
}

/** What the daemon saves with a message. */
export interface TurnMeta {
  /** The agent gives this message back as long as it has not read it. */
  hands_back?: boolean;
  /** What a message of kind "answer" answers. */
  question?: string;
  lane_id?: string;
  status?: string;
  /** Of an answer from a named agent: who it is, the files it changed, how its work was checked and what it keeps from it. */
  agent?: AgentName;
  /** Another agent called it, so its answer is part of that one's work. Not said before 0.11.0. */
  by_agent?: boolean;
  /** The tasks a message of the person gave to agents. */
  calls?: string[];
  changed_files?: string[];
  checks?: Checked[];
  learned?: Pick<Lesson, "when" | "do"> | null;
  kind?: string;
  /** The memories and rules its agent had. Not said before 0.15.0. */
  guidance?: Guidance;
  /** The newest steps of the turn. Before 0.10.0 they were the first ones. */
  tools?: WorkToolStep[];
  /** The same, of a subagent's reply. */
  tool_trace?: WorkToolStep[];
  error?: boolean;
  /** A letter for each step before those. */
  older_steps?: string;
  /** With kind "crew_draft": the agent that was suggested. */
  draft?: string;
  /** How many steps the turn took. */
  tool_calls?: number;
  /** What the agent said about its work on the way. Replies saved before 0.10.0 have it in their text. */
  notes?: WorkNote[];
  plan?: PlanStepEntry[];
  duration_ms?: number;
  interrupted?: boolean;
  /** The agent read a message here and goes on with the same reply below it. */
  goes_on?: boolean;
  /** What the agent was asked to do: the work, a plan for it, or only an answer. */
  mode?: TurnMode;
  stopped_by_user?: boolean;
  /** Of a message about a pull request: its page, what the agent got, and whether NB Code sent it by itself. */
  url?: string;
  sent?: string;
  watch?: boolean;
  /** Of a message an automation sent: its title, why it started, and which of its steps this is. `sent` is there too. */
  automation?: string;
  why?: string | null;
  step?: number;
  steps?: number;
  /** Of a note about a separate copy: the run of its setup or cleanup, the files that came along, the others with the
   *  reason, and what is wrong with the project's file. */
  run?: string | null;
  copied?: string[];
  left_out?: [string, string][];
  problem?: string | null;
  /** Why the message could not be saved yet. It is lost when NB Code quits before that works. */
  unsaved?: string;
  failure?: TurnFailure;
  /** What a goal took, with kind "goal_end". */
  turns?: number;
  seconds?: number;
}

export function readTurnMeta(json: string): TurnMeta {
  try {
    return (JSON.parse(json || "{}") as TurnMeta | null) ?? {};
  } catch {
    return {};
  }
}

/** How failed replies ended before causes were saved: the provider's own words, without a cause. */
const OLD_FAILURE_RE = /(?:^|\n\n)⚠ (?:The turn failed|Turn interrupted after \d+ tool calls|Interrupted): ([\s\S]*)$/;

const OLD_CAUSES: [RegExp, TurnCause, string][] = [
  [/overloaded|\b(?:503|529)\b|busy/i, "overloaded", "The model was too busy to answer."],
  [/\b401\b|unauthori[sz]ed|not (?:signed|logged) in|invalid.{0,12}key|authentication/i, "sign_in", "The model's provider needs you to sign in again."],
  [/usage limit|quota|insufficient|billing|credit/i, "usage_limit", "This account has reached its usage limit."],
  [/\b429\b|rate.?limit|too many requests/i, "rate_limit", "Too many requests were sent in a short time."],
  [/context.{0,20}(?:length|window)|too long|maximum.{0,12}tokens/i, "context_full", "The conversation has grown too long for this model."],
  [/unreachable|timed? ?out|connection|network|dns/i, "network", "The connection to the model was lost."],
];

/** Takes the failure out of a saved reply, leaving the part that did arrive. */
export function splitTurnFailure(content: string, meta: TurnMeta): { text: string; failure: TurnFailure | null } {
  if (meta.failure) {
    const ending = `⚠ ${meta.failure.reason}`;
    const text = content.trimEnd();
    return { text: text.endsWith(ending) ? text.slice(0, -ending.length).trimEnd() : text, failure: meta.failure };
  }
  const old = meta.interrupted ? OLD_FAILURE_RE.exec(content) : null;
  if (!old) return { text: content, failure: null };
  const [, cause, reason] = OLD_CAUSES.find(([pattern]) => pattern.test(old[1])) ?? [null, "unknown" as const, "An error stopped this reply."];
  return { text: content.slice(0, old.index), failure: { cause, reason, detail: old[1].trim() } };
}
