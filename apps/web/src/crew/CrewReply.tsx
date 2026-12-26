import { useMemo, useState } from "react";
import { Clock, Check, CheckCircle2, ChevronRight, CornerDownLeft, FileDiff, GitMerge, GraduationCap, Loader2, Minus, PanelRightOpen, RotateCcw, ShieldAlert, Square, Trash2, TriangleAlert, X } from "lucide-react";
import { api, errorText } from "../api";
import { ActionDialog } from "../components/ActionDialog";
import { ApprovalReason } from "../components/ApprovalReason";
import { CopyButton } from "../components/CopyButton";
import { MarkdownView } from "../components/MarkdownView";
import { ModelIcon } from "../components/ModelIcon";
import { TurnActivity } from "../components/WorkLog";
import { formatDuration, formatModelLabel } from "../modelLabels";
import type { Checked, TurnMeta } from "../turnFailure";
import type { ApprovalRequest, SubagentLane, TimelineItem } from "../types";
import { formatTimeFull, formatTimeShort } from "../utils/notifications";
import { replyParts, told } from "../workLog";
import { isAtWork, showCrewForm, useCrew, useDrafts, type AgentName } from "./crew";
import { nameOf } from "./roles";

const SMALL =
  "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-[11.5px] font-medium whitespace-nowrap transition active:scale-95 disabled:opacity-50 touch:h-11 touch:px-3.5";
const QUIET = `${SMALL} bg-[var(--glass-pill)] text-[var(--fg-muted)] hover:bg-[var(--glass-pill-hover)] hover:text-[var(--fg)]`;
const STRONG = `${SMALL} bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110`;

interface CrewReplyProps {
  item: TimelineItem;
  agent: AgentName;
  meta: TurnMeta;
  /** Its task, while this is the last answer to it. */
  lane?: SubagentLane;
  thoughts?: string;
  find?: RegExp;
  onOpen?: (laneId: string) => void;
  onReply?: (agent: AgentName) => void;
  onNotify?: (message: string) => void;
}

/** What a named agent answered in the thread: its words, its work folded behind them, what it changed and how that was checked. */
export function CrewReply({ item, agent, meta, lane, thoughts, find, onOpen, onReply, onNotify }: CrewReplyProps) {
  const parts = useMemo(() => replyParts(item.content, meta), [item.content, meta]);
  const failed = meta.status === "failed";
  const stopped = meta.status === "cancelled";
  const draft = useDrafts().find(({ member }) => member.id === agent.id);
  const [starting, setStarting] = useState(false);
  const [unfolded, setUnfolded] = useState(false);
  const isCalled = !meta.by_agent;
  const open = isCalled || unfolded || Boolean(find);
  const waits = Boolean(lane?.branch) && !isAtWork(lane!);
  const again = async () => {
    setStarting(true);
    try {
      await api.retryLane(lane!.project_id, lane!.id);
    } catch (err) {
      onNotify?.(`${agent.name} could not start again: ${errorText(err)}`);
    } finally {
      setStarting(false);
    }
  };
  const changes = Boolean(meta.changed_files?.length) && <Changes files={meta.changed_files!} name={agent.name} lane={lane} onNotify={onNotify} />;
  const checkFailed = !failed && !stopped && Boolean(meta.checks?.some(({ ok }) => ok === false));
  const how = failed ? "could not finish" : stopped ? "was stopped" : checkFailed ? "a check failed" : "";
  const tone = failed ? "text-[var(--danger)]" : checkFailed ? "text-[var(--warning)]" : "text-[var(--fg-muted)]";
  const EndIcon = failed ? X : stopped ? Square : checkFailed ? TriangleAlert : CheckCircle2;
  return (
    <article data-crew-reply={agent.name} aria-label={`Reply from ${agent.name}`}>
      {isCalled ? (
        <div className="flex items-baseline gap-2 text-[13px]">
          <span className="font-semibold tracking-[-0.01em]">{agent.name}</span>
          {how && <span className={`text-[12px] ${tone}`}>{how}</span>}
          <time dateTime={item.created_at} title={formatTimeFull(item.created_at)} className="ml-auto shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">
            {formatTimeShort(item.created_at)}
          </time>
        </div>
      ) : (
        <button
          type="button"
          data-crew-unfold={agent.name}
          aria-expanded={open}
          onClick={() => setUnfolded(!unfolded)}
          className="nb-receipt-pill flex w-full items-center gap-2 rounded-[16px] px-3 py-2 text-left text-[12.5px] text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11"
        >
          <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />
          <EndIcon aria-hidden className={`h-3.5 w-3.5 shrink-0 ${how ? tone : "text-[var(--success)]"}`} />
          <span className="shrink-0 font-medium text-[var(--fg)]">{agent.name}</span>
          {how && <span className={`shrink-0 ${tone}`}>{how}</span>}
          <span className="min-w-0 flex-1 truncate">{!failed && !stopped && firstLine(parts.answer)}</span>
          {item.latency_ms != null && <span className="shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">{formatDuration(item.latency_ms)}</span>}
        </button>
      )}
      {!open && waits && changes}
      {open && (
        <div className={isCalled ? "mt-1" : "nb-reveal mt-2 ml-3 border-l-2 border-[var(--border)] pl-3.5"}>
          <div className="space-y-1.5">
            {Boolean(parts.notes.length || meta.tools?.length) && (
              <TurnActivity messageId={item.id} meta={meta} notes={parts.notes} thoughts={thoughts} durationMs={item.latency_ms ?? null} endedAt={item.created_at} find={find} />
            )}
            {parts.answer && (
              <div data-message-text="true">
                <MarkdownView content={parts.answer} whole={Boolean(find)} />
              </div>
            )}
            {changes}
            {Boolean(meta.checks?.length) && <Checks checks={meta.checks!} />}
            {meta.learned && (
              <p data-crew-learned="true" title={meta.learned.when} className="flex gap-1.5 text-[11.5px] leading-snug text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
                <GraduationCap className="mt-px h-3.5 w-3.5 shrink-0" />
                <span>Learned: {meta.learned.do}</span>
              </p>
            )}
            <div className="-ml-1.5 flex select-none flex-wrap items-center gap-1 text-[11px] text-[var(--fg-subtle)]">
              {draft && !isAtWork({ status: lane?.status ?? "" }) && (
                <button type="button" data-crew-save-draft={agent.name} onClick={() => showCrewForm({ draft })} className={STRONG}>
                  Keep {agent.name}, or change it
                </button>
              )}
              {(failed || stopped) && lane && !isAtWork(lane) && (
                <button type="button" data-crew-again="true" disabled={starting} onClick={() => void again()} className={STRONG}>
                  <RotateCcw className="h-3 w-3" /> Try again
                </button>
              )}
              {onReply && (
                <button type="button" data-crew-answer={agent.id} onClick={() => onReply(agent)} className={ACTION}>
                  <CornerDownLeft className="h-3 w-3" /> Answer {agent.name}
                </button>
              )}
              {onOpen && meta.lane_id && (
                <button type="button" onClick={() => onOpen(meta.lane_id!)} className={ACTION}>
                  <PanelRightOpen className="h-3 w-3" /> Its work
                </button>
              )}
              <CopyButton text={told(parts)} title="Copy message" className={ACTION} />
              {item.model && (
                <span className="ml-auto inline-flex min-w-0 items-center gap-1.5 tabular-nums">
                  <ModelIcon model={item.model} className="size-3" />
                  <span className="truncate">{[formatModelLabel(item.model), item.latency_ms != null && formatDuration(item.latency_ms)].filter(Boolean).join(" · ")}</span>
                </span>
              )}
            </div>
          </div>
        </div>
      )}
    </article>
  );
}

/** What an answer begins with, without its signs for bold, code and headings. */
const firstLine = (text: string) => text.trimStart().split("\n")[0].replace(/^#+\s*|\*\*|`/g, "");

const ACTION =
  "inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] whitespace-nowrap transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:px-2.5";

/** The files an agent changed in its own copy, and the click that brings them into the thread. */
function Changes({ files, name, lane, onNotify }: { files: string[]; name: string; lane?: SubagentLane; onNotify?: (message: string) => void }) {
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [open, setOpen] = useState(false);
  const waits = lane?.branch && !isAtWork(lane);
  const run = async (failed: string, work: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await work();
    } catch (err) {
      onNotify?.(`${failed}: ${errorText(err)}`);
    } finally {
      setBusy(false);
      setAsking(false);
    }
  };
  const add = () =>
    run("Nothing was added", async () => {
      const { merged, message } = await api.mergeLane(lane!.project_id, lane!.id);
      if (!merged) throw new Error(message || "The changes don't fit together.");
    });
  return (
    <div data-crew-changes={files.length} className="my-1 rounded-[14px] bg-[var(--glass-pill)] px-3 py-2 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="inline-flex min-w-0 items-center gap-1.5 rounded-md font-medium text-[var(--fg)] hover:text-[var(--accent)] touch:min-h-11">
          <FileDiff className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
          <span className="tabular-nums">
            {files.length} {files.length === 1 ? "file" : "files"} changed
          </span>
        </button>
        {lane && !lane.branch && lane.activity_detail && (
          <span data-crew-changes-done="true" className="inline-flex items-center gap-1 text-[11.5px] text-[var(--fg-subtle)]">
            <Check className="h-3 w-3" /> {lane.activity_detail}
          </span>
        )}
        {waits && (
          <span className="ml-auto flex flex-wrap gap-1.5">
            <button type="button" data-crew-discard="true" disabled={busy} onClick={() => setAsking(true)} className={QUIET}>
              <Trash2 className="h-3 w-3" /> Discard
            </button>
            <button type="button" data-crew-add="true" disabled={busy} onClick={() => void add()} className={STRONG}>
              <GitMerge className="h-3 w-3" /> {busy && !asking ? "Adding…" : "Add to this thread"}
            </button>
          </span>
        )}
      </div>
      {open && (
        <ul className="nb-reveal mt-1.5 space-y-0.5 font-mono text-[11.5px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">
          {files.map((file) => (
            <li key={file}>{file}</li>
          ))}
        </ul>
      )}
      {asking && (
        <ActionDialog
          title={`Discard what ${name} changed?`}
          icon={<Trash2 className="h-4 w-4 text-[var(--danger)]" />}
          busy={busy}
          onClose={() => setAsking(false)}
          footer={
            <button
              type="button"
              data-crew-discard-confirm="true"
              disabled={busy}
              onClick={() => void run("Not everything was discarded", () => api.discardLane(lane!.project_id, lane!.id))}
              className="inline-flex h-8 items-center rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] disabled:opacity-50"
            >
              Discard
            </button>
          }
        >
          <p>Its copy of the project is deleted, with the {files.length === 1 ? "file" : `${files.length} files`} it changed there. Its answer stays. This can&apos;t be undone.</p>
        </ActionDialog>
      )}
    </div>
  );
}

function markOf({ ok }: Checked) {
  if (ok === null) return { Icon: Minus, tone: "text-[var(--fg-subtle)]", says: "to know" };
  return ok ? { Icon: Check, tone: "text-[var(--success)]", says: "passed" } : { Icon: X, tone: "text-[var(--danger)]", says: "failed" };
}

/** What was checked after its work. A click tells how, and what came out. */
function Checks({ checks }: { checks: Checked[] }) {
  const [open, setOpen] = useState(false);
  const explained = checks.filter((check) => check.detail);
  const more = explained.length > 0;
  return (
    <div data-crew-checks={checks.length} className="text-[11.5px] text-[var(--fg-muted)]">
      <button type="button" aria-expanded={more ? open : undefined} disabled={!more} onClick={() => setOpen(!open)} className="-ml-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 rounded-md px-1 text-left enabled:hover:text-[var(--fg)] touch:min-h-11">
        {checks.map((check) => {
          const { Icon, tone, says } = markOf(check);
          return (
            <span key={check.what} data-crew-checked={String(check.ok)} className="inline-flex min-w-0 items-center gap-1 [overflow-wrap:anywhere]">
              <Icon aria-label={says} className={`h-3 w-3 shrink-0 ${tone}`} /> {check.what}
            </span>
          );
        })}
        {more && <ChevronRight className={`h-3 w-3 text-[var(--fg-subtle)] transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />}
      </button>
      {open && (
        <dl className="nb-reveal mt-1 space-y-1.5">
          {explained.map((check) => (
            <div key={check.what}>
              <dt className={explained.length === 1 ? "sr-only" : undefined}>{check.what}</dt>
              <dd className={`mt-0.5 max-h-40 overflow-auto rounded-md bg-[var(--code-bg)] px-2 py-1.5 text-[11px] whitespace-pre-wrap [overflow-wrap:anywhere] ${check.words ? "leading-relaxed" : "font-mono"}`}>{check.detail}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}

/** Someone at work in this thread: a named agent, or a helper without a name. The answer takes this place. */
export function CrewAtWork({ lane, approvals, onOpen, onDecide, onNotify }: {
  lane: SubagentLane;
  approvals: ApprovalRequest[];
  onOpen: (lane: SubagentLane) => void;
  onDecide: (approvalId: string, approved: boolean) => void;
  onNotify: (message: string) => void;
}) {
  const everyone = [...useCrew(), ...useDrafts().map(({ member }) => member)];
  const name = nameOf(lane, everyone);
  const waits = lane.status === "awaiting_approval";
  // Its provider refused it for now. Its line says when it goes on by itself.
  const refused = lane.status === "queued";
  const passed = lane.gates.filter((gate) => gate.passed).length;
  const stop = () => void api.cancelLane(lane.project_id, lane.id).catch((err) => onNotify(`${name} could not be stopped: ${errorText(err)}`));
  const tryNow = () => void api.retryLane(lane.project_id, lane.id).catch((err) => onNotify(`${name} could not go on: ${errorText(err)}`));
  return (
    <div data-crew-at-work={name}>
      <div className="flex items-center gap-1 rounded-lg pr-1 text-[12.5px] text-[var(--fg-muted)] transition-colors hover:bg-[var(--surface-hover)]">
        {/* What it is doing changes several times a second, so only that it began and that it asks is read out. */}
        <p className="sr-only" aria-live="polite">
          {waits ? `${name} needs your answer` : refused ? `${name} tries again by itself` : `${name} is at work`}
        </p>
        <button type="button" data-crew-open={lane.id} title={`${lane.title}\nOpen its work`} onClick={() => onOpen(lane)} className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left touch:min-h-11">
          {waits ? <ShieldAlert aria-hidden className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" /> : refused ? <Clock aria-hidden className="h-3.5 w-3.5 shrink-0" /> : <Loader2 aria-hidden className="h-3.5 w-3.5 shrink-0 text-[var(--accent)] motion-safe:animate-spin" />}
          <span className="shrink-0 font-medium text-[var(--fg)]">{name}</span>
          <span className="hidden max-w-[45%] min-w-0 truncate sm:block">{lane.title}</span>
          <span data-crew-doing="true" className={`min-w-0 flex-1 truncate ${waits ? "text-[var(--warning)]" : "text-[var(--fg-subtle)]"}`}>
            {waits ? "Needs your answer" : lane.activity_detail || "Reading the thread…"}
          </span>
          {lane.gates.length > 0 && (
            <span className="shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">
              {passed} of {lane.gates.length} checks
            </span>
          )}
          <span data-crew-model={lane.model} title={`It runs on ${formatModelLabel(lane.model)}`} className="hidden shrink-0 sm:block">
            <ModelIcon model={lane.model} className="size-3.5" />
          </span>
        </button>
        {refused && (
          <button type="button" data-crew-try-now={lane.id} aria-label={`Let ${name} try now`} title="Try now" onClick={tryNow} className="nb-tool-btn shrink-0 hover:text-[var(--fg)]">
            <RotateCcw className="h-3 w-3" />
          </button>
        )}
        <button type="button" data-crew-stop={lane.id} aria-label={`Stop ${name}`} title="Stop" onClick={stop} className="nb-tool-btn shrink-0 hover:text-[var(--danger)]">
          <Square className="h-2.5 w-2.5 fill-current" />
        </button>
      </div>
      {approvals.map((asked) => (
        <div key={asked.id} data-crew-approval={asked.id} className="mt-1 mb-1.5 ml-7 rounded-[14px] bg-[var(--glass-pill)] px-3 py-2 text-[12px]">
          <div className="[overflow-wrap:anywhere]"><ApprovalReason text={asked.reason} /></div>
          <p className="mt-1 max-h-28 overflow-auto rounded-md bg-[var(--code-bg)] px-2 py-1.5 font-mono text-[11px] text-[var(--fg-muted)] [overflow-wrap:anywhere]">{asked.canonical_args_json}</p>
          <div className="mt-2 flex gap-1.5">
            <button type="button" onClick={() => onDecide(asked.id, true)} className={STRONG}>
              Allow
            </button>
            <button type="button" onClick={() => onDecide(asked.id, false)} className={QUIET}>
              Deny
            </button>
          </div>
        </div>
      ))}
    </div>
  );
}
