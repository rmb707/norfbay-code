import { memo, useEffect, useMemo, useState } from "react";
import { Brain, Hourglass, ListChecks, Minimize2 } from "lucide-react";
import { useSettingUp } from "../actions/settingUp";
import { allThoughts, saidNotes, type StreamingTurn } from "../liveTurn";
import { formatDuration, formatModelLabel, runsOnOwnMachines } from "../modelLabels";
import { classifyTool, stepCount, toolTarget, workSections, type StepKind } from "../workLog";
import { MarkdownView } from "./MarkdownView";
import { LogEntries, WorkSections } from "./WorkLog";
import { CATEGORIES, Chevron, DISCLOSURE, doingNow, draftKind, draftWords, goesByName, isDone, isRunning, PlanSteps, SUMS_UP } from "./WorkStep";
import { ModelIcon } from "./ModelIcon";

const LIVE_REASONING_TAIL_LIMIT = 6000;
const THOUGHT_HEADLINE_SLICE = 1200;

const META_NOISE_RE =
  /^(?:but\s+instruction|instruction:|system:|wait[,!.\s]|hmm[,!.\s]|okay[,!.\s]|ok[,!.\s]|let\s+me\b|let's\b|actually[,!.\s]|note:|remember:|the\s+user\b|user\s+wants\b|i\s+should\b|i\s+need\s+to\b)/i;

/** The newest finished sentence of the reasoning that says something on its own. */
function extractThoughtHeadline(reasoning: string): string {
  const raw = reasoning.slice(-THOUGHT_HEADLINE_SLICE).trim();
  const lines = raw.split(/\n+/);
  const candidates: string[] = [];
  lines.forEach((line, i) => {
    const cleaned = line
      .replace(/^#{1,6}\s*/, "")
      .replace(/^[-*•>\d.)]{1,12}\s+/, "")
      .replace(/\*\*|`/g, "")
      .trim();
    const sentences = cleaned.match(/[^.!?]+[.!?]/g) ?? (i < lines.length - 1 ? [cleaned] : []);
    for (const sentence of sentences) {
      const text = sentence.trim();
      if (text.length >= 18 && !META_NOISE_RE.test(text)) candidates.push(text);
    }
  });
  const chosen = candidates.at(-1) ?? "";
  return chosen.length > 94 ? `${chosen.slice(0, 92)}…` : chosen;
}

/** Agents that run on this computer name their program here. The model says enough then. */
const PROGRAMS = new Set(["claude-code", "codex", "cursor"]);

const ElapsedClock = memo(function ElapsedClock({ startedAt }: { startedAt: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, []);
  return (
    <span data-work-rail-timer="true" className="text-[12.5px] font-medium tabular-nums text-[var(--fg-muted)]">
      Working for {formatDuration(now - startedAt)}
    </span>
  );
});

/** Silence of a model on the owner's own machines after which it probably waits for one to be free. */
const QUEUED_AFTER_MS = 20_000;

/** Whether `sign` stayed the same for `ms`, counted from `since` where that is known. */
function useUnchangedFor(sign: string, ms: number, since?: number): boolean {
  const [quietSign, setQuietSign] = useState<string | null>(null);
  useEffect(() => {
    const id = window.setTimeout(() => setQuietSign(sign), Math.max(0, ms - (since ? Date.now() - since : 0)));
    return () => window.clearTimeout(id);
  }, [sign, ms, since]);
  return quietSign === sign;
}

/** How many of the newest notes a running turn shows. */
const NEWEST = 3;

/** The turn that is running now. */
export const WorkActivityRail = memo(function WorkActivityRail({ turn, quiet = false }: { turn: StreamingTurn; /** Only that it works, without how. */ quiet?: boolean }) {
  const { threadId, startedAt, model, node, reasoning, text, notes, older, tools, plan, drafting } = turn;
  // Apart from the reasoning, which grows many times a second and would rebuild the whole log each time.
  const said = useMemo(() => saidNotes(notes), [notes]);
  const thoughts = useMemo(() => allThoughts(notes, reasoning), [notes, reasoning]);
  const [thoughtOpen, setThoughtOpen] = useState(false);
  const [tasksOpen, setTasksOpen] = useState(false);
  const settingUp = useSettingUp(threadId);

  const running = tools.findLast(isRunning);
  const { past, entries } = useMemo(() => {
    const sections = workSections(said, { older, steps: tools });
    const current = sections[sections.length - 1].entries.map((entry) =>
      running && entry.steps.includes(running) ? { ...entry, steps: entry.steps.filter((step) => step !== running) } : entry,
    );
    return { past: sections.slice(0, -1), entries: current.filter((entry) => entry.note || stepCount(entry) > 0) };
  }, [said, older, tools, running]);
  const headline = useMemo(() => extractThoughtHeadline(thoughts), [thoughts]);
  const currentStep = plan.find((step) => step.status === "in_progress") ?? plan.find((step) => step.status === "pending");
  const kind = running && classifyTool(running);
  const target = running && kind ? toolTarget(running, kind) : "";
  const thinking = !running && !text;
  /** The turn ran into an error and is about to end. */
  const failed = Boolean(turn.error);
  /** The agent asked something, and goes on once it is answered. */
  const waiting = Boolean(turn.pending_input);
  const begun = Boolean(text || reasoning || older || tools.length);
  const sign = [threadId, startedAt, older.length, tools.length, running?.id, drafting, reasoning.slice(-60)].join(" ");
  const silent = useUnchangedFor(sign, QUEUED_AFTER_MS, begun ? undefined : startedAt);
  const queued = silent && thinking && !drafting && !failed && !waiting && !settingUp && !turn.over && runsOnOwnMachines(turn.provider_id, model);

  return (
    <div data-work-rail-live={quiet ? "quiet" : "true"} className="space-y-2.5">
      <div className={`flex items-center gap-2 ${quiet ? "" : "border-b border-[var(--border)]/65 pb-2"}`}>
        <span aria-hidden="true" className={`h-1.5 w-1.5 shrink-0 rounded-full ${failed ? "bg-[var(--danger)]" : `motion-safe:animate-pulse ${waiting ? "bg-[var(--status-input)]" : "bg-[var(--accent)]"}`}`} />
        {failed ? (
          <span className="text-[12.5px] font-medium text-[var(--danger)]">Something went wrong</span>
        ) : waiting ? (
          <span data-work-rail-waiting="true" className="text-[12.5px] font-medium text-[var(--status-input)]">Waiting for you</span>
        ) : (
          <ElapsedClock startedAt={startedAt} />
        )}
        {(model || node) && (
          <span className="ms-auto flex min-w-0 items-center gap-1.5 text-[11px] text-[var(--fg-subtle)]" title={model}>
            {model && <ModelIcon model={model} working={!failed && !waiting && !queued} className="size-3.5" />}
            <span className="truncate">{[model && formatModelLabel(model), node && !PROGRAMS.has(node) && node].filter(Boolean).join(" · ")}</span>
          </span>
        )}
      </div>

      {!quiet && <>
      {plan.length > 0 && (
        <div className="text-[12.5px]">
          <button type="button" data-work-rail-tasks="true" aria-expanded={tasksOpen} onClick={() => setTasksOpen((v) => !v)} className={DISCLOSURE}>
            <ListChecks className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
            <span className="min-w-0 flex-1 truncate tabular-nums">
              {plan.filter(isDone).length} of {plan.length} tasks done
              {currentStep ? ` · ${currentStep.content}` : ""}
            </span>
            <Chevron open={tasksOpen} />
          </button>
          {tasksOpen && (
            <div className="nb-reveal px-1 pt-1 ps-6">
              <PlanSteps plan={plan} live />
            </div>
          )}
        </div>
      )}

      {past.length > 0 && <WorkSections sections={past} from={startedAt} to={NaN} />}
      {entries.length > 0 && <LogEntries entries={entries} first={NEWEST} />}

      {thoughts && (
        <div className="text-[12.5px]">
          <button type="button" data-work-rail-thought="true" aria-expanded={thoughtOpen} onClick={() => setThoughtOpen((v) => !v)} className={DISCLOSURE}>
            <Brain className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
            <span className={`min-w-0 flex-1 truncate ${thinking && !drafting && !failed && !waiting && !queued ? "nb-shimmer-text font-medium" : ""}`}>{headline || "Thinking…"}</span>
            <Chevron open={thoughtOpen} />
          </button>
          {thoughtOpen && (
            // Reversed, so the box stays on the newest words while they arrive.
            <div tabIndex={0} aria-label="Reasoning" data-work-rail-reasoning-tail="true" className="nb-reveal mt-1 flex max-h-72 flex-col-reverse overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)]/60 px-3 py-2">
              <div dir="auto" className="whitespace-pre-wrap leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
                {thoughts.length > LIVE_REASONING_TAIL_LIMIT ? `… ${thoughts.slice(-LIVE_REASONING_TAIL_LIMIT)}` : thoughts}
              </div>
            </div>
          )}
        </div>
      )}

      {text && <MarkdownView content={text} live />}

      {queued && (
        <div data-work-rail-queued="true" className="flex items-start gap-2 text-[12.5px]">
          <Hourglass className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
          <p className="min-w-0 text-[var(--fg-muted)]">
            <span className="font-medium text-[var(--fg)]">Probably waiting for its turn.</span> Your local computers answer a few chats at a time, and take longer to read long ones. This one goes on by itself.
          </p>
        </div>
      )}

      {!failed && !waiting && !queued && (running || drafting || (!text && !thoughts)) && (
        <div data-work-rail-active-step="true" className="flex items-center gap-2 text-[12.5px]">
          {running && kind ? <StepIcon kind={kind} /> : drafting === SUMS_UP ? <Minimize2 className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" /> : drafting ? <StepIcon kind={draftKind(drafting)} /> : <Brain className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />}
          <span className="nb-shimmer-text shrink-0 font-medium">
            {running && kind ? (goesByName(kind) || !target ? doingNow(running) : CATEGORIES[kind].doing) : drafting ? draftWords(drafting) : settingUp ? "Waiting until this copy is set up…" : "Thinking…"}
          </span>
          {target && <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-[var(--fg-muted)]">{target}</span>}
        </div>
      )}
      </>}
    </div>
  );
});

function StepIcon({ kind }: { kind: StepKind }) {
  const Icon = CATEGORIES[kind].icon;
  return <Icon className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />;
}
