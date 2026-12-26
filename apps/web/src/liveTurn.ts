import type {
  ActiveRunSnapshot,
  ContextSize,
  PendingUserInput,
  PlanStepEntry,
  StreamEvent,
} from "./types";
import { countOlder, stepCount, type WorkNote, type WorkToolStep } from "./workLog";

export interface StreamingTurn {
  threadId: string;
  startedAt: number;
  provider_id: string;
  model: string;
  node?: string;
  reasoning: string;
  text: string;
  /** What the agent said about the work so far, each with the number of steps before it. */
  notes: WorkNote[];
  tools: WorkToolStep[];
  /** A letter for each step before `tools`. */
  older: string;
  /** The tool whose call the model is writing. */
  drafting?: string;
  plan: PlanStepEntry[];
  /** Ids of messages sent meanwhile that the agent has not read. They stand below the live reply. */
  unread: string[];
  pending_input?: PendingUserInput | null;
  context?: ContextSize;
  error?: string;
  /** Built only from events this window received, so the run may have begun earlier. */
  partial?: boolean;
  /** The reply text was reset by an event we saw, so `text` is complete from there. */
  textReset?: boolean;
  /** The model is finished or was stopped. The reply stays up until its saved copy is here. */
  over?: boolean;
  /** Since when the daemon's next answer is to replace this turn. */
  replaceSince?: number;
}

const REASONING_CAP = 24_000;
const CAP_MARK = "… ";

/** Keep only the tail of very long live reasoning so rendering stays cheap. */
export function capReasoning(text: string): string {
  return text.length > REASONING_CAP ? `${CAP_MARK}${text.slice(-REASONING_CAP)}` : text;
}

export function partialTurn(threadId: string): StreamingTurn {
  return {
    threadId,
    startedAt: Date.now(),
    provider_id: "",
    model: "",
    reasoning: "",
    text: "",
    notes: [],
    tools: [],
    older: "",
    plan: [],
    unread: [],
    partial: true,
  };
}

/** The turn after one event of its stream. */
export function applyEvent(cur: StreamingTurn, ev: StreamEvent): StreamingTurn {
  switch (ev.type) {
    case "meta": {
      const route = { provider_id: ev.provider_id, model: ev.model, node: ev.node, drafting: undefined };
      if (!ev.started) return { ...cur, ...route };
      // The run begins here, so what follows is all of it.
      return {
        ...partialTurn(cur.threadId),
        ...route,
        partial: false,
        ...(cur.over ? {} : { startedAt: cur.startedAt, unread: cur.unread }),
      };
    }
    case "reasoning_delta":
      return { ...cur, reasoning: capReasoning(cur.reasoning + ev.text), drafting: undefined };
    case "text_delta":
      return { ...cur, text: cur.text + ev.text, drafting: undefined };
    case "note": {
      const note = ev.note ?? { at: stepCount({ older: cur.older, steps: cur.tools }), text: ev.text.trim(), time: Date.now(), thought: ev.thought };
      const notes = [...cur.notes, note];
      if (ev.thought) return { ...cur, notes, reasoning: cur.reasoning.endsWith(ev.text) ? cur.reasoning.slice(0, -ev.text.length) : cur.reasoning };
      return { ...cur, notes, text: ev.reply ?? "", textReset: true };
    }
    case "tool_draft":
      return { ...cur, drafting: ev.name };
    case "tool_call": {
      cur = { ...cur, drafting: undefined };
      if (cur.tools.some((t) => t.id === ev.id)) {
        const again = (t: WorkToolStep): WorkToolStep => ({ ...t, name: ev.name || t.name, arguments: ev.arguments || t.arguments, status: "running" });
        return { ...cur, tools: cur.tools.map((t) => (t.id === ev.id ? again(t) : t)) };
      }
      const step: WorkToolStep = { id: ev.id, name: ev.name, arguments: ev.arguments, status: "running", seen_at: Date.now() };
      const { older, steps } = countOlder({ older: cur.older, steps: [...cur.tools, step] });
      return { ...cur, older, tools: steps };
    }
    case "tool_result": {
      // The call may have started before this window joined; its name comes from the snapshot.
      const joined = cur.partial && !cur.tools.some((t) => t.id === ev.call_id);
      const tools: WorkToolStep[] = joined
        ? [...cur.tools, { id: ev.call_id, name: "", arguments: "", status: "running" }]
        : cur.tools;
      return {
        ...cur,
        tools: tools.map((t) =>
          t.id === ev.call_id
            ? {
                ...t,
                output: ev.output,
                is_error: ev.is_error,
                call_digest: ev.call_digest,
                status: ev.is_error ? "error" : "done",
                duration_ms: t.seen_at ? Date.now() - t.seen_at : undefined,
              }
            : t,
        ),
      };
    }
    case "plan_update":
      return { ...cur, plan: ev.entries };
    case "context":
      return { ...cur, context: { tokens: ev.tokens, cached: ev.cached, window: ev.window, sums_up_at: ev.sums_up_at } };
    case "steer_applied":
      cur = ev.restarted ? { ...goOn(cur), startedAt: Date.now() } : ev.parts?.length ? goOn(cur) : cur;
      return { ...cur, unread: cur.unread.slice(ev.messages) };
    case "steer_queued": {
      if (cur.unread.includes(ev.message.id)) return cur;
      // It takes the place of the copy that was shown while it was being sent.
      const sending = cur.unread.findIndex((id) => id.startsWith("opt_"));
      const at = sending < 0 ? cur.unread.length : sending;
      return { ...cur, unread: cur.unread.toSpliced(at, 1, ev.message.id) };
    }
    case "user_input_required":
      return {
        ...cur,
        pending_input: {
          request_id: ev.request_id,
          thread_id: cur.threadId,
          question: ev.question,
          options: ev.options ?? [],
          placeholder: ev.placeholder ?? null,
          created_at_ms: Date.now(),
        },
      };
    case "user_input_resolved":
      return {
        ...(ev.parts?.length ? goOn(cur) : cur),
        // The next question can already be up.
        pending_input: cur.pending_input?.request_id === ev.request_id ? null : cur.pending_input,
      };
    case "error":
      return { ...cur, error: `${ev.code}: ${ev.message}` };
    case "done":
      return { ...cur, over: true };
    default:
      return cur;
  }
}

/**
 * The notes a running turn said. Short thoughts arrive as notes between the steps too, but while the turn runs they
 * would push what it says and does off the screen.
 */
export function saidNotes(notes: WorkNote[]): WorkNote[] {
  return notes.filter((note) => !note.thought);
}

/** All that a running turn thought, as one text. */
export function allThoughts(notes: WorkNote[], reasoning: string): string {
  return [...notes.filter((note) => note.thought).map((note) => note.text), reasoning.trim()].filter(Boolean).join("\n\n");
}

/** The turn of the open thread. One of another thread is never shown, and without an open thread there is none. */
export function turnOnScreen(threadId: string | null, seen: StreamingTurn | null, run: ActiveRunSnapshot | null): StreamingTurn | null {
  const local = seen?.threadId === threadId ? seen : null;
  const snapshot = run?.thread_id === threadId ? turnFromSnapshot(run) : null;
  if (!local) return snapshot;
  if (local.partial) return snapshot ? continueFromSnapshot(snapshot, local) : { ...local, tools: local.tools.filter((t) => t.name) };
  return { ...local, pending_input: local.pending_input !== undefined ? local.pending_input : (snapshot?.pending_input ?? null) };
}

/** What was written and done so far is saved, and the reply goes on from there. */
function goOn(turn: StreamingTurn): StreamingTurn {
  return { ...turn, partial: false, reasoning: "", text: "", notes: [], tools: [], older: "", drafting: undefined };
}

export function turnFromSnapshot(run: ActiveRunSnapshot): StreamingTurn {
  return {
    threadId: run.thread_id,
    startedAt: run.started_at_ms || Date.now(),
    provider_id: run.provider_id,
    model: run.model,
    node: run.node ?? undefined,
    reasoning: run.reasoning ?? "",
    text: run.text ?? "",
    notes: run.notes ?? [],
    older: run.older_steps ?? "",
    drafting: run.drafting,
    tools: (run.tools ?? []).map((t) => ({
      id: t.id,
      name: t.name,
      arguments: t.arguments,
      output: t.output ?? undefined,
      is_error: t.is_error,
      call_digest: t.call_digest ?? undefined,
      status: t.status,
    })),
    plan: run.plan ?? [],
    unread: (run.unread ?? []).map((message) => message.id),
    pending_input: run.pending_input ?? null,
    context: run.context ?? undefined,
    error: run.error ?? undefined,
  };
}

/**
 * Join two pieces of one stream. The snapshot (`head`) can already contain the
 * first deltas we received ourselves (`tail`), so the longest shared stretch is
 * counted once.
 */
function joinOverlap(head: string, tail: string): string {
  if (!head || !tail) return head + tail;
  const fail = new Int32Array(tail.length);
  let k = 0;
  for (let i = 1; i < tail.length; i++) {
    while (k > 0 && tail[i] !== tail[k]) k = fail[k - 1];
    if (tail[i] === tail[k]) k++;
    fail[i] = k;
  }
  k = 0;
  for (let i = Math.max(0, head.length - tail.length); i < head.length; i++) {
    while (k > 0 && (k === tail.length || head[i] !== tail[k])) k = fail[k - 1];
    if (head[i] === tail[k]) k++;
  }
  return head + tail.slice(k);
}

/**
 * A window that joins mid-run (reload, second client) only receives the events
 * from then on. Put them on top of the server's snapshot of the run so far.
 */
export function continueFromSnapshot(base: StreamingTurn, live: StreamingTurn): StreamingTurn {
  const liveTools = new Map(live.tools.map((t) => [t.id, t]));
  const tools = base.tools.map((t) => {
    const newer = liveTools.get(t.id);
    if (!newer) return t;
    liveTools.delete(t.id);
    return {
      ...t,
      ...newer,
      name: newer.name || t.name,
      arguments: newer.arguments || t.arguments,
      output: newer.output ?? t.output,
      status: t.status !== "running" && newer.status === "running" ? t.status : newer.status,
    };
  });
  for (const t of live.tools) {
    if (liveTools.has(t.id) && t.name) tools.push(t);
  }
  const known = new Set(base.notes.map((note) => `${note.at} ${note.text}`));
  // A thought that became a note since the snapshot was taken.
  const moved = live.notes.find((note) => note.thought && base.reasoning.trimEnd().endsWith(note.text));
  const before = moved ? base.reasoning.slice(0, base.reasoning.lastIndexOf(moved.text)) : base.reasoning;
  return {
    ...live,
    startedAt: base.startedAt,
    provider_id: live.provider_id || base.provider_id,
    model: live.model || base.model,
    node: live.node ?? base.node,
    reasoning: live.reasoning.startsWith(CAP_MARK)
      ? live.reasoning
      : capReasoning(joinOverlap(before, live.reasoning)),
    text: live.textReset ? live.text : joinOverlap(base.text, live.text),
    notes: [...base.notes, ...live.notes.filter((note) => !known.has(`${note.at} ${note.text}`))],
    tools,
    older: base.older,
    drafting: live.drafting ?? (live.reasoning || live.text || live.tools.length ? undefined : base.drafting),
    plan: live.plan.length > 0 ? live.plan : base.plan,
    unread: Array.from(new Set([...base.unread, ...live.unread])),
    pending_input: live.pending_input !== undefined ? live.pending_input : base.pending_input,
    context: live.context ?? base.context,
    error: live.error ?? base.error,
  };
}
