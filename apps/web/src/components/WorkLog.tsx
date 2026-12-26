import { Fragment, memo, useCallback, useMemo, useRef, useState } from "react";
import { Brain } from "lucide-react";
import { api, errorText } from "../api";
import { formatDuration } from "../modelLabels";
import type { TurnMeta } from "../turnFailure";
import { formatTimeFull, formatTimeShort } from "../utils/notifications";
import { describeSteps, failures, stepCount, workSections, type Steps, type WorkEntry, type WorkNote, type WorkSection, type WorkToolStep } from "../workLog";
import { MarkdownView } from "./MarkdownView";
import { Chevron, isDone, PlanSteps, ToolStep } from "./WorkStep";

/** Loads what the steps of a saved reply gave back. */
interface Output {
  problem?: string;
  onLoad?: () => void;
}

const FOLD =
  "-ms-1.5 inline-flex max-w-full items-center gap-1.5 rounded-lg px-1.5 py-0.5 text-start text-[12px] text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11";

function Failed({ steps }: { steps: Steps }) {
  const failed = failures(steps);
  return failed > 0 && <span className="text-[var(--danger)]"> · {failed} failed</span>;
}

/** The steps after a note: one says what it was, several fold to a line. */
function StepsFold({ steps: all, output, unfolded = false }: { steps: Steps; output?: Output; unfolded?: boolean }) {
  const [open, setOpen] = useState(unfolded);
  const { older, steps } = all;
  const rows = steps.map((step, i) => <ToolStep key={step.id || i} tool={step} problem={output?.problem} onLoadOutput={output?.onLoad} />);
  if (!older && steps.length < 2) return <div className="-ms-2">{rows}</div>;
  return (
    <div>
      <button type="button" data-work-steps="true" aria-expanded={open} onClick={() => setOpen(!open)} className={FOLD}>
        <Chevron open={open} />
        <span className="min-w-0 tabular-nums">
          {describeSteps(all)}
          <Failed steps={all} />
        </span>
      </button>
      {open && (
        <div className="nb-reveal -ms-2 pt-0.5">
          {older && (
            <p className="px-2 py-1 text-[11.5px] text-[var(--fg-subtle)]">
              {steps.length > 0 ? `${older.length.toLocaleString()} earlier steps here are only counted.` : "These steps are only counted."} A long reply keeps its newest steps in full.
            </p>
          )}
          {rows}
        </div>
      )}
    </div>
  );
}

/** One note of the agent, when it said it, and what it did then. */
const LogEntry = memo(function LogEntry({ entry, output, unfolded, whole }: { entry: WorkEntry; output?: Output; unfolded?: boolean; whole?: boolean }) {
  const { note } = entry;
  const said = note?.time ? new Date(note.time).toISOString() : "";
  return (
    <li data-work-entry="true" className="relative">
      <span aria-hidden="true" className="absolute -start-[calc(1rem+3px)] top-[7px] h-[5px] w-[5px] rounded-full bg-[var(--border-strong)]" />
      {note && (
        <div className="flex items-start gap-3">
          <div data-message-text="true" data-work-thought={note.thought || undefined} className={`min-w-0 flex-1 [&>div]:text-[13px] [&>div]:leading-[1.55] ${note.thought ? "[&>div]:text-[var(--fg-muted)]" : ""}`}>
            <MarkdownView content={note.text} whole={whole} />
          </div>
          {said && (
            <time dateTime={said} title={formatTimeFull(said)} className="shrink-0 pt-0.5 text-[11px] whitespace-nowrap tabular-nums text-[var(--fg-subtle)]">
              {formatTimeShort(said)}
            </time>
          )}
        </div>
      )}
      {stepCount(entry) > 0 && <StepsFold steps={entry} output={output} unfolded={unfolded} />}
    </li>
  );
});

/** Entries that are on the page at once. The rest come when asked for. */
const PAGE = 40;

/** Notes and steps in the order they happened, the newest `first` of them until more are asked for. */
export function LogEntries({ entries, first = PAGE, output, unfolded, whole }: { entries: WorkEntry[]; first?: number; output?: Output; unfolded?: boolean; whole?: boolean }) {
  const [more, setMore] = useState(0);
  const hidden = whole ? 0 : Math.max(0, entries.length - first - more);
  const earlier = useMemo(() => {
    const before = entries.slice(0, hidden);
    const notes = before.filter((entry) => entry.note).length;
    const steps = before.reduce((sum, entry) => sum + stepCount(entry), 0);
    return [notes > 0 && `${notes} earlier ${notes === 1 ? "update" : "updates"}`, steps > 0 && `${steps.toLocaleString()} ${steps === 1 ? "step" : "steps"}`].filter(Boolean).join(" · ");
  }, [entries, hidden]);
  return (
    <ol className="ms-[7px] space-y-2.5 border-s border-[var(--border)] ps-4">
      {hidden > 0 && (
        <li>
          <button type="button" data-work-earlier="true" onClick={() => setMore(more + PAGE)} className={FOLD}>
            <Chevron open={false} />
            <span className="tabular-nums">{earlier}</span>
          </button>
        </li>
      )}
      {entries.slice(hidden).map((entry, i) => (
        <LogEntry key={hidden + i} entry={entry} output={output} unfolded={unfolded} whole={whole} />
      ))}
    </ol>
  );
}

function Thoughts({ text, whole }: { text: string; whole?: boolean }) {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <button type="button" data-work-thoughts="true" aria-expanded={open} onClick={() => setOpen(!open)} className={FOLD}>
        <Chevron open={open} />
        <Brain className="h-3.5 w-3.5 shrink-0" />
        <span>Reasoning</span>
      </button>
      {open && (
        <div tabIndex={0} aria-label="Reasoning" className="nb-reveal mt-1 max-h-[60vh] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)]/60 px-3.5 py-2.5 [&>div]:text-[13px] [&>div]:text-[var(--fg-muted)]">
          <MarkdownView content={text} whole={whole} />
        </div>
      )}
    </div>
  );
}

/** From this many steps on, how many there were says more than what each was. */
const MANY_STEPS = 60;

function label({ entries }: WorkSection, ms: number, total: number): string {
  const all: Steps = { older: entries.map((entry) => entry.older).join(""), steps: entries.flatMap((entry) => entry.steps) };
  const taken = Math.max(stepCount(all), total);
  const updates = entries.filter((entry) => entry.note).length;
  const did =
    taken > stepCount(all) || taken >= MANY_STEPS
      ? `${taken.toLocaleString()} steps`
      : taken > 0
        ? describeSteps(all)
        : updates > 0 && !ms
          ? `${updates} ${updates === 1 ? "update" : "updates"}`
          : "";
  return [ms > 0 && `Worked for ${formatDuration(ms)}`, did].filter(Boolean).join(" · ");
}

/** The work before a report or the answer: one line, which opens to the log. */
function WorkFold({
  section,
  text,
  meta,
  thoughts,
  output,
  find,
}: {
  section: WorkSection;
  text: string;
  meta?: TurnMeta;
  thoughts?: string;
  output: Output;
  find?: RegExp;
}) {
  const [openedByReader, setOpen] = useState(false);
  const found = Boolean(find && section.entries.some((entry) => entry.note && entry.note.text.search(find) >= 0));
  const open = openedByReader || found;
  const plan = meta?.plan ?? [];
  const steps = section.entries.flatMap((entry) => entry.steps);
  const missing = (meta?.tool_calls ?? 0) - (meta?.older_steps?.length ?? 0) - (meta?.tools?.length ?? 0);
  return (
    <div data-work-rail-completed="true">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={FOLD}>
        <Chevron open={open} />
        <span className="min-w-0 tabular-nums">
          {text}
          {missing <= 0 && <Failed steps={{ older: section.entries.map((entry) => entry.older).join(""), steps }} />}
        </span>
      </button>
      {open && (
        <div className="nb-reveal space-y-2.5 pt-2 pb-1.5">
          {plan.length > 0 && (
            <div className="ps-[7px]">
              <PlanSteps plan={plan} />
            </div>
          )}
          {thoughts && <Thoughts text={thoughts} />}
          {section.entries.length > 0 && <LogEntries entries={section.entries} output={output} unfolded={section.entries.length === 1} whole={found} />}
          {missing > 0 && (
            <p className="ps-[7px] text-[11.5px] text-[var(--fg-subtle)]">
              Only the first {(meta?.tools?.length ?? 0).toLocaleString()} of {meta?.tool_calls?.toLocaleString()} steps were saved.
            </p>
          )}
        </div>
      )}
    </div>
  );
}

/** Every part of the work folded to one line, with the reports in between. `from` and `to` are its start and end. */
export function WorkSections({
  sections,
  from,
  to,
  meta,
  thoughts,
  output = {},
  find,
}: {
  sections: WorkSection[];
  from: number;
  to: number;
  /** Of the saved reply. What it says about the whole turn stands in the first part. */
  meta?: TurnMeta;
  thoughts?: string;
  output?: Output;
  find?: RegExp;
}) {
  const plan = meta?.plan ?? [];
  return sections.map((section, i) => {
    const began = i === 0 ? from : (sections[i - 1].report?.time ?? NaN);
    // Older replies don't tell when a report was written. Then the first part has the time of all.
    const ended = i === 0 && !section.report?.time ? to : (section.report?.time ?? to);
    const text = label(section, ended - began || 0, sections.length === 1 || !section.report?.time ? (i === 0 ? (meta?.tool_calls ?? 0) : 0) : 0);
    const first = i === 0 ? { meta, thoughts } : {};
    return (
      <Fragment key={i}>
        {(section.entries.length > 0 || (i === 0 && (plan.length > 0 || thoughts))) && (
          <WorkFold
            section={section}
            text={text || (plan.length > 0 ? `${plan.filter(isDone).length} of ${plan.length} tasks done` : "Reasoning")}
            output={output}
            find={find}
            {...first}
          />
        )}
        {section.report && (
          <div data-message-text="true" data-work-report="true" className="pb-2">
            <MarkdownView content={section.report.text} whole={Boolean(find)} />
          </div>
        )}
      </Fragment>
    );
  });
}

const NONE: WorkToolStep[] = [];

/** What a finished turn did on the way to its answer, which follows below. */
export const TurnActivity = memo(function TurnActivity({
  messageId,
  meta,
  notes,
  thoughts,
  durationMs,
  endedAt,
  find,
}: {
  messageId: string;
  meta: TurnMeta;
  notes: WorkNote[];
  /** What the model thought, when it said so. */
  thoughts?: string;
  durationMs: number | null;
  endedAt: string;
  /** Opens the part where these words are. */
  find?: RegExp;
}) {
  const [loaded, setLoaded] = useState<WorkToolStep[] | null>(null);
  const [problem, setProblem] = useState("");
  const loading = useRef(false);
  const onLoad = useCallback(async () => {
    if (loading.current) return;
    loading.current = true;
    setProblem("");
    try {
      setLoaded((await api.messageTools(messageId)).tools);
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      loading.current = false;
    }
  }, [messageId]);
  const output = useMemo(() => ({ problem, onLoad }), [problem, onLoad]);
  const steps = loaded ?? meta.tools ?? NONE;
  const sections = useMemo(() => workSections(notes, { older: meta.older_steps ?? "", steps }), [notes, meta, steps]);
  const end = Date.parse(endedAt);
  return <WorkSections sections={sections} from={durationMs ? end - durationMs : NaN} to={end} meta={meta} thoughts={thoughts} output={output} find={find} />;
});
