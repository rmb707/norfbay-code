import { useMemo, useState } from "react";
import {
  ArrowLeft,
  ArrowUp,
  Bot,
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  CornerDownRight,
  Cpu,
  ExternalLink,
  FolderOpen,
  GitBranch,
  GitMerge,
  Loader2,
  Plus,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
  Trash2,
  XCircle,
} from "lucide-react";
import { ApprovalReason } from "./ApprovalReason";
import { api, errorText } from "../api";
import type {
  ApprovalRequest,
  LaneDetailPayload,
  SubagentLane,
  TimelineItem,
} from "../types";
import { saveLaneDraft, sendLaneDraft, useLaneDraft } from "../composer/laneDrafts";
import { readTurnMeta } from "../turnFailure";
import { replyParts, rowsOf } from "../workLog";
import { useCrew } from "../crew/crew";
import { nameOf } from "../crew/roles";
import { ActionDialog, Code } from "./ActionDialog";
import { MarkdownView } from "./MarkdownView";
import { UnsavedNotice } from "./UnsavedNotice";
import { Tooltip } from "./Tooltip";
import { TurnActivity } from "./WorkLog";

const LANE_STATUS_LABELS: Record<SubagentLane["status"], string> = {
  queued: "Waiting",
  running: "Working",
  awaiting_approval: "Needs your answer",
  completed: "Finished",
  failed: "Failed",
  cancelled: "Stopped",
};

/** The helpers of a thread, those at work first. */
export function SubagentList({ lanes, onOpen, onStart }: { lanes: SubagentLane[]; onOpen: (lane: SubagentLane) => void; onStart: () => void }) {
  const crew = useCrew();
  const [limit, setLimit] = useState(50);
  const shown = lanes.length > limit ? lanes.slice(0, limit) : lanes;
  const hidden = lanes.length - shown.length;
  return (
    <div className="min-h-0 flex-1 space-y-1.5 overflow-y-auto p-3">
      <button type="button" onClick={onStart} className="nb-side-action mb-2.5 w-full gap-2 px-3">
        <Plus aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
        Call an agent
      </button>
      {lanes.length === 0 && <p className="px-2 py-4 text-center text-[11.5px] text-[var(--fg-subtle)]">Agents you start show here.</p>}
      {shown.map((lane) => {
        const over = lane.status === "completed" || lane.status === "cancelled";
        const tone = lane.status === "failed" ? "text-[var(--danger)]" : over ? "text-[var(--fg-subtle)]" : "text-[var(--accent)]";
        return (
          <button key={lane.id} type="button" onClick={() => onOpen(lane)} className="nb-glass-card w-full rounded-[13px] p-2.5 text-left touch:min-h-11">
            <span className="flex items-center justify-between gap-2">
              <span className="truncate text-[12px] font-medium text-[var(--fg)]">{lane.title}</span>
              <span className={`shrink-0 text-[10.5px] ${tone}`}>{LANE_STATUS_LABELS[lane.status]}</span>
            </span>
            <span className="mt-0.5 block truncate text-[10.5px] text-[var(--fg-subtle)]">
              {nameOf(lane, crew)} · {lane.activity_detail || lane.model}
            </span>
          </button>
        );
      })}
      {hidden > 0 && (
        <button
          type="button"
          onClick={() => setLimit((n) => n + 100)}
          className="nb-side-action w-full justify-center px-3 text-[11.5px] tabular-nums"
        >
          Show {Math.min(100, hidden)} more ({hidden.toLocaleString()} remaining)
        </button>
      )}
    </div>
  );
}

function fmtTok(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}K`;
  return String(n);
}

export function SubagentPanel({
  data,
  approvals,
  onSelectLane,
  onRefresh,
  onNotify,
  onClose,
}: {
  data: LaneDetailPayload;
  approvals: ApprovalRequest[];
  onSelectLane?: (lane: SubagentLane) => void;
  onRefresh: () => Promise<void>;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
  onClose: () => void;
}) {
  const { lane, parent_lane, child_lanes = [], timeline, stats } = data;
  const steerText = useLaneDraft(lane.id);
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState<"merge" | "discard" | null>(null);

  /** Runs one action at a time and says what went wrong. */
  const run = async (failed: string, work: () => Promise<string | void>) => {
    if (busy) return;
    setBusy(true);
    try {
      const done = await work();
      if (done) onNotify(done, { tone: "success" });
      await onRefresh();
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
    } finally {
      setBusy(false);
    }
  };

  const mergeWork = () =>
    run("Nothing was merged", async () => {
      const res = await api.mergeLane(lane.project_id, lane.id);
      setAsking(null);
      if (!res.merged) throw new Error(res.message || "The branches don't fit together.");
      return res.message || "Merged into your project";
    });

  const discardWork = () =>
    run("Not everything was discarded", async () => {
      await api.discardLane(lane.project_id, lane.id);
      setAsking(null);
      return "The agent's work was discarded";
    });

  const running = lane.status === "running" || lane.status === "queued" || stats.is_active;
  // The provider refused it for now. Its line says when it goes on by itself.
  const waits = lane.status === "queued" && !stats.is_active;
  const needsApproval = lane.status === "awaiting_approval" || approvals.length > 0;
  const stopped = lane.status === "cancelled";
  const crew = useCrew();
  const ctxPct = Math.min(
    100,
    stats.context_window > 0 ? Math.round((stats.context_tokens / stats.context_window) * 100) : 0,
  );
  const cachePct =
    stats.tokens_in > 0 ? Math.round((stats.cached_tokens / stats.tokens_in) * 100) : 0;

  const sendSteer = () =>
    run("Your instruction was not sent", () => sendLaneDraft(lane.id, (content) => api.sendLaneMessage(lane.project_id, lane.id, { content })));
  const stop = () => run("The agent could not be stopped", async () => void (await api.cancelLane(lane.project_id, lane.id)));
  const retry = (stronger: boolean) =>
    run("The agent could not start again", async () => void (await api.retryLane(lane.project_id, lane.id, stronger)));
  const decide = (approvalId: string, approved: boolean) =>
    run("Your answer was not sent", async () => void (await api.decideApproval(approvalId, approved)));

  const shortDir = stats.working_dir.replace(/^\/(Users|home)\/[^/]+/, "~");

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      {/* Subagent Title + Live Action Controls */}
      <div className="max-h-[55vh] min-w-0 shrink-0 space-y-3 overflow-y-auto border-b border-[var(--border)]/70 p-3.5">
        {parent_lane && (
          <button
            type="button"
            data-parent-lane-link={parent_lane.id}
            onClick={() => onSelectLane?.(parent_lane)}
            className="inline-flex max-w-full items-center gap-1.5 rounded-full bg-[var(--glass-pill)] px-2.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--glass-pill-hover)] hover:text-[var(--fg)] active:scale-[0.98]"
          >
            <ArrowLeft className="h-3 w-3 shrink-0" />
            <span className="shrink-0 text-[10.5px] text-[var(--fg-subtle)]">
              {nameOf(parent_lane, crew)}
            </span>
            <span className="truncate">{parent_lane.title}</span>
          </button>
        )}
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              {waits ? (
                <Clock className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
              ) : running ? (
                <Loader2 className="h-3.5 w-3.5 shrink-0 motion-safe:animate-spin text-[var(--accent)]" />
              ) : needsApproval ? (
                <ShieldAlert className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
              ) : lane.status === "completed" ? (
                <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
              ) : stopped ? (
                <Square className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
              ) : (
                <XCircle className="h-3.5 w-3.5 shrink-0 text-[var(--danger)]" />
              )}
              <span className="sr-only">
                {waits ? LANE_STATUS_LABELS.queued : running ? "Working" : needsApproval ? "Needs your answer" : LANE_STATUS_LABELS[lane.status]}
              </span>
              <span className="text-[12px] font-medium text-[var(--fg-muted)]">{nameOf(lane, crew)}</span>
              {(lane.depth ?? 0) > 0 ? (
                <span className="shrink-0 rounded-full bg-[var(--glass-pill)] px-2 py-0.5 text-[10px] font-medium text-[var(--fg-subtle)]">
                  Helper
                </span>
              ) : child_lanes.length > 0 ? (
                <span className="shrink-0 rounded-full bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent)]">
                  {child_lanes.length} {child_lanes.length === 1 ? "helper" : "helpers"}
                </span>
              ) : null}
              <span className="truncate text-[13.5px] font-semibold tracking-[-0.015em] text-[var(--fg)]">
                {lane.title}
              </span>
            </div>
            {lane.activity_detail && (
              <div
                className={`mt-1 truncate text-[11px] ${
                  needsApproval
                    ? "text-[var(--warning)]"
                    : running
                      ? "text-[var(--accent)]"
                      : "text-[var(--fg-subtle)]"
                }`}
              >
                {lane.activity_detail}
              </div>
            )}
          </div>

          <button
            type="button"
            data-subagent-back-btn="true"
            onClick={onClose}
            className="inline-flex shrink-0 items-center gap-1 rounded-full bg-[var(--glass-pill)] px-2.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--glass-pill-hover)] hover:text-[var(--fg)] active:scale-95"
            aria-label="Back to all subagents"
          >
            <ArrowLeft className="h-3 w-3" />
            <span>Subagents</span>
          </button>
        </div>

        <div className="nb-inspector-well space-y-2.5 rounded-[16px] p-3 text-xs tabular-nums">
          <div className="flex items-center justify-between gap-2 text-[11.5px] text-[var(--fg-muted)]">
            <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
              <Cpu className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
              <span className="truncate font-medium text-[var(--fg)]">{stats.host}</span>
            </span>
            <span className="truncate text-[11px] text-[var(--fg-subtle)]">
              {lane.model} · {lane.effort}
            </span>
          </div>

          <div className="flex items-center justify-between gap-2 text-[11.5px]">
            <button
              type="button"
              onClick={() =>
                void api.openPath(stats.working_dir).catch((err) => onNotify(`The folder could not be opened: ${errorText(err)}`, { tone: "danger" }))
              }
              className="inline-flex min-w-0 items-center gap-1.5 truncate text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
              title={`Open ${stats.working_dir}`}
            >
              <FolderOpen className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
              <span className="truncate">{shortDir}</span>
              <ExternalLink className="h-2.5 w-2.5 shrink-0 opacity-55" />
            </button>
            {lane.branch && (
              <span className="inline-flex min-w-0 max-w-1/2 items-center gap-1 text-[11px] text-[var(--fg-subtle)]">
                <GitBranch className="h-2.5 w-2.5" />
                <span className="truncate">{lane.branch.replace(/^nb\//, "")}</span>
              </span>
            )}
          </div>

          <div>
            <div className="flex flex-wrap items-center justify-between gap-x-2 text-[11px]">
              <span className="font-medium text-[var(--fg)]">
                {stats.context_window > 0 ? (
                  <>
                    Context {fmtTok(stats.context_tokens)} of {fmtTok(stats.context_window)}{" "}
                    <span className="text-[var(--fg-muted)]">({ctxPct}%)</span>
                  </>
                ) : (
                  `Context ${stats.context_tokens > 0 ? fmtTok(stats.context_tokens) : "not measured yet"}`
                )}
              </span>
              <span className="text-[var(--fg-subtle)]">
                {fmtTok(stats.tokens_out)} written
                {cachePct > 0 ? ` · ${cachePct}% from cache` : ""}
              </span>
            </div>
            <div role="meter" aria-label="Context usage" aria-valuenow={ctxPct} aria-valuemin={0} aria-valuemax={100} className="mt-1.5 h-[5px] w-full overflow-hidden rounded-full bg-[var(--surface-active)]">
              <div
                style={{ width: `${ctxPct}%` }}
                className={`h-full rounded-full motion-safe:transition-[width] duration-500 ${
                  ctxPct > 80
                    ? "bg-[var(--danger)]"
                    : ctxPct > 55
                      ? "bg-[var(--warning)]"
                      : "bg-[var(--success)]"
                }`}
              />
            </div>
          </div>
        </div>

        <div className="space-y-1.5">
        <div className="flex items-center gap-2">
          {waits && (
            <button
              type="button"
              data-try-now="true"
              onClick={() => void retry(false)}
              disabled={busy}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-[12px] bg-[var(--glass-pill)] py-2 text-xs font-medium text-[var(--fg)] transition hover:bg-[var(--glass-pill-hover)] active:scale-[0.98] disabled:opacity-40"
            >
              <RotateCcw className="h-3 w-3 text-[var(--fg-muted)]" /> Try now
            </button>
          )}
          {running ? (
            <button
              type="button"
              onClick={() => void stop()}
              disabled={busy}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-[12px] bg-[var(--danger)]/14 py-2 text-xs font-medium text-[var(--danger)] transition hover:bg-[var(--danger)]/22 active:scale-[0.98] disabled:opacity-40"
            >
              <Square className="h-3 w-3 fill-current" /> Stop
            </button>
          ) : (
            <>
              <button
                type="button"
                onClick={() => void retry(false)}
                disabled={busy}
                className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-[12px] bg-[var(--glass-pill)] py-2 text-xs font-medium text-[var(--fg)] transition hover:bg-[var(--glass-pill-hover)] active:scale-[0.98] disabled:opacity-40"
              >
                <RotateCcw className="h-3 w-3 text-[var(--fg-muted)]" /> Retry
              </button>
              <Tooltip label="Try again with a stronger model" hint="NB Code picks one that is available" side="bottom">
                <button
                  type="button"
                  onClick={() => void retry(true)}
                  disabled={busy}
                  className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-[12px] bg-[var(--accent-soft)]/70 py-2 text-xs font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)] active:scale-[0.98] disabled:opacity-40"
                >
                  <Sparkles className="h-3 w-3" /> Stronger model
                </button>
              </Tooltip>
            </>
          )}
        </div>
        {!running && lane.branch && (
          <div className="flex items-center gap-2">
            <button
              type="button"
              data-lane-merge-btn="true"
              aria-haspopup="dialog"
              onClick={() => setAsking("merge")}
              disabled={busy}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-[12px] bg-[var(--success)]/15 py-1.5 text-[11.5px] font-medium text-[var(--success)] transition hover:bg-[var(--success)]/24 active:scale-[0.98] disabled:opacity-40"
            >
              <GitMerge className="h-3.5 w-3.5" />
              Merge its work
            </button>
            <button
              type="button"
              data-lane-discard-btn="true"
              disabled={busy}
              aria-haspopup="dialog"
              onClick={() => setAsking("discard")}
              className="inline-flex items-center justify-center gap-1 rounded-[12px] bg-[var(--glass-pill)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:text-[var(--danger)] active:scale-[0.98] disabled:opacity-40"
            >
              <Trash2 className="h-3 w-3" />
              Discard
            </button>
          </div>
        )}
        </div>
      </div>

      {/* Scrollable Subagent Approvals + Gates + Live Timeline */}
      <div className="min-w-0 flex-1 space-y-3 overflow-y-auto overflow-x-hidden p-3 text-xs">
        {approvals.length > 0 && (
          <div className="space-y-2 rounded-xl border border-[var(--warning)]/35 bg-[var(--warning)]/10 p-3">
            <div className="font-medium text-[var(--warning)]">
              The agent needs your answer
            </div>
            {approvals.map((a) => (
              <div key={a.id} className="rounded-lg bg-[var(--surface)] p-3 text-xs tabular-nums">
                <div className="text-[var(--fg)]"><ApprovalReason text={a.reason} /></div>
                <div className="mt-2 max-h-36 overflow-auto rounded-md bg-[var(--code-bg)] p-2 font-mono text-[11px] break-all text-[var(--fg-muted)]">
                  {a.tool_name}: {a.canonical_args_json}
                </div>
                <div className="mt-3 flex flex-wrap gap-2 font-sans">
                  <button
                    type="button"
                    onClick={() => void decide(a.id, true)}
                    disabled={busy}
                    className="rounded-md bg-[var(--accent)] px-3 py-1.5 text-xs hover:opacity-80 font-medium text-[var(--accent-fg)] disabled:opacity-40"
                  >
                    Allow and go on
                  </button>
                  <button
                    type="button"
                    onClick={() => void decide(a.id, false)}
                    disabled={busy}
                    className="rounded-md border border-[var(--border-strong)] px-3 py-1.5 text-xs hover:opacity-80 text-[var(--fg-muted)] disabled:opacity-40"
                  >
                    Deny and stop
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}

        {child_lanes.length > 0 && (
          <div
            data-child-lanes-section="true"
            className="nb-inspector-well space-y-2 rounded-[16px] p-3"
          >
            <div className="flex items-center justify-between px-0.5">
              <span className="text-[11px] font-semibold tracking-[-0.01em] text-[var(--fg-muted)]">
                Helpers of this agent
              </span>
              <span className="text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                {child_lanes.filter((c) => c.status === "completed").length} of {child_lanes.length} done
              </span>
            </div>
            <div className="space-y-1.5 border-l border-[var(--border-strong)]/70 pl-2.5">
              {child_lanes.map((child) => {
                const cRunning = child.status === "running" || child.status === "queued";
                const cDone = child.status === "completed";
                const cApproval = child.status === "awaiting_approval";
                return (
                  <button
                    key={child.id}
                    type="button"
                    data-child-lane-id={child.id}
                    onClick={() => onSelectLane?.(child)}
                    className="group flex w-full items-start justify-between gap-2 rounded-[12px] bg-[var(--surface)]/75 px-2.5 py-2 text-left transition-all duration-150 hover:translate-x-[2px] hover:bg-[var(--surface-elevated)] active:scale-[0.99]"
                  >
                    <div className="flex min-w-0 items-start gap-1.5">
                      <CornerDownRight className="mt-0.5 h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          {cRunning ? (
                            <Loader2 className="h-3 w-3 shrink-0 motion-safe:animate-spin text-[var(--accent)]" />
                          ) : cApproval ? (
                            <ShieldAlert className="h-3 w-3 shrink-0 text-[var(--warning)]" />
                          ) : cDone ? (
                            <CheckCircle2 className="h-3 w-3 shrink-0 text-[var(--success)]" />
                          ) : child.status === "cancelled" ? (
                            <Square className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
                          ) : (
                            <XCircle className="h-3 w-3 shrink-0 text-[var(--danger)]" />
                          )}
                          <span className="shrink-0 text-[10.5px] font-medium text-[var(--fg-subtle)]">{nameOf(child, crew)}</span>
                          <span className="truncate text-[12px] font-medium text-[var(--fg)]">
                            {child.title}
                          </span>
                        </div>
                        <div className="mt-0.5 truncate text-[11px] text-[var(--fg-subtle)]">
                          {cRunning && child.activity_detail
                            ? child.activity_detail
                            : child.receipt?.summary
                              ? child.receipt.summary
                              : `${child.model} · ${child.status}`}
                        </div>
                      </div>
                    </div>
                    <ChevronRight className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] transition-transform group-hover:translate-x-0.5 group-hover:text-[var(--fg)]" />
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {/* Acceptance Gates */}
        {lane.gates.length > 0 && (
          <div className="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-2.5">
            <div className="tabular-nums text-[11px] text-[var(--fg-subtle)]">
              Checks
            </div>
            {lane.gates.map((g, i) => (
              <div
                key={i}
                className="flex items-start justify-between gap-2 rounded-lg bg-[var(--surface-elevated)] px-2 py-1.5 tabular-nums text-[10.5px]"
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-1.5 text-[var(--fg)]">
                    {g.passed === true ? (
                      <ShieldCheck className="h-3 w-3 shrink-0 text-[var(--success)]" />
                    ) : g.passed === false ? (
                      <XCircle className="h-3 w-3 shrink-0 text-[var(--danger)]" />
                    ) : (
                      <Bot className="h-3 w-3 shrink-0 text-[var(--fg-muted)]" />
                    )}
                    <span className="sr-only">{g.passed === true ? "Passed" : g.passed === false ? "Failed" : "Pending"}</span>
                    <span className="truncate">{g.name}</span>
                  </div>
                  {g.evidence && (
                    <div className="mt-0.5 truncate text-[10px] text-[var(--fg-subtle)]">
                      {g.evidence}
                    </div>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}

        {/* Subagent Timeline */}
        <div className="space-y-2.5">
          {rowsOf(timeline).map((row) => (
            <CompactLaneMessage key={row.item.id} {...row} />
          ))}
          {timeline.length === 0 && !running && <p className="py-4 text-center text-[var(--fg-muted)]">This agent has not written anything.</p>}
          {running && !lane.activity_detail && (
            <div className="flex items-center gap-2 tabular-nums text-[11px] text-[var(--accent)]">
              <span className="size-2 rounded-full bg-current motion-safe:animate-pulse" />
              <span>Working…</span>
            </div>
          )}
        </div>
      </div>

      <div className="shrink-0 border-t border-[var(--border)]/70 p-3">
        <div
          style={{ boxShadow: "inset 0 1px 0 var(--glass-highlight)" }}
          className="flex items-end gap-2 rounded-[18px] border border-[var(--glass-rim)] bg-[var(--glass-surface)] px-3 py-2 transition focus-within:border-[var(--glass-rim-focus)]"
        >
          <textarea
            rows={1}
            value={steerText}
            onChange={(e) => saveLaneDraft(lane.id, e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                if (steerText.trim()) void sendSteer();
              }
            }}
            aria-label="Instruction for this agent"
            placeholder={running ? "Tell it what to change" : "Give it more to do"}
            className="nb-composer-input min-h-[26px] min-w-0 flex-1 resize-none bg-transparent py-0.5 text-[12.5px] leading-[1.45] text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:outline-none"
          />
          <button
            type="button"
            aria-label="Send"
            onClick={() => void sendSteer()}
            disabled={!steerText.trim() || busy}
            className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-full transition-all duration-150 ${
              steerText.trim()
                ? "bg-[var(--accent)] text-[var(--accent-fg)] shadow-[0_4px_12px_-3px_var(--accent-glow)] hover:scale-[1.06] active:scale-90"
                : "bg-[var(--surface-active)] text-[var(--fg-subtle)] opacity-45"
            }`}
            title="Send"
          >
            <ArrowUp className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {asking && (
        <ActionDialog
          title={asking === "merge" ? "Merge this agent's work?" : "Discard this agent's work?"}
          icon={asking === "merge" ? <GitMerge className="h-4 w-4 text-[var(--accent)]" /> : <Trash2 className="h-4 w-4 text-[var(--danger)]" />}
          busy={busy}
          onClose={() => setAsking(null)}
          footer={
            <button
              type="button"
              data-lane-confirm={asking}
              disabled={busy}
              onClick={() => void (asking === "merge" ? mergeWork() : discardWork())}
              className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 font-medium disabled:opacity-50 ${
                asking === "merge" ? "bg-[var(--accent)] text-[var(--accent-fg)]" : "bg-[var(--danger)] text-[var(--danger-fg)]"
              }`}
            >
              {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {asking === "merge" ? "Merge" : "Discard"}
            </button>
          }
        >
          {asking === "merge" ? (
            <p>
              Everything on <Code>{lane.branch}</Code> goes into the branch your project folder is on. Changes it did not
              commit are committed first. Its folder and branch are then removed. Nothing is pushed.
            </p>
          ) : (
            <p>
              This deletes the agent&apos;s folder and its branch <Code>{lane.branch}</Code>, with everything it changed
              there. It can&apos;t be undone.
            </p>
          )}
        </ActionDialog>
      )}
    </div>
  );
}

function CompactLaneMessage({ item, thoughts }: { item: TimelineItem; thoughts?: string }) {
  const [open, setOpen] = useState(false);

  if (item.role === "reasoning") {
    return (
      <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="flex w-full items-center gap-1.5 tabular-nums text-[10.5px] text-[var(--fg-subtle)] hover:text-[var(--fg-muted)]"
        >
          {open ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
          <Brain className="h-3 w-3" />
          Thinking
        </button>
        {open && (
          <div className="mt-1.5 max-h-44 overflow-y-auto whitespace-pre-wrap text-[12px] leading-relaxed text-[var(--fg-muted)]">{item.content}</div>
        )}
      </div>
    );
  }

  if (item.role === "receipt") {
    const firstLine =
      item.content.split("\n")[0]?.replace(/\*\*/g, "").replace(/`/g, "") || "Subagent result";
    return (
      <div className="nb-receipt-pill rounded-[14px] px-3 py-2">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="flex w-full items-center gap-1.5 text-left text-[11.5px] font-medium text-[var(--fg-muted)] hover:text-[var(--fg)]"
        >
          {open ? <ChevronDown className="h-3 w-3 shrink-0" /> : <ChevronRight className="h-3 w-3 shrink-0" />}
          <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          <span className="truncate">{firstLine}</span>
        </button>
        {open && (
          <div className="mt-2 border-t border-[var(--border)]/70 pt-2 text-[11.5px]">
            <MarkdownView content={item.content} />
          </div>
        )}
      </div>
    );
  }

  if (item.role === "user") {
    return (
      <div className="nb-inspector-well rounded-[14px] px-3 py-2.5 text-[12px] leading-relaxed text-[var(--fg)] whitespace-pre-wrap">
        {item.content}
      </div>
    );
  }

  return <LaneReply item={item} thoughts={thoughts} />;
}

function LaneReply({ item, thoughts }: { item: TimelineItem; thoughts?: string }) {
  const { meta, notes, answer } = useMemo(() => {
    const read = readTurnMeta(item.metadata_json);
    const meta = { ...read, tools: read.tool_trace };
    return { meta, ...replyParts(item.content, meta) };
  }, [item.content, item.metadata_json]);

  return (
    <div
      className={`space-y-2 rounded-[14px] p-3 text-[12.5px] ${
        meta.error
          ? "border border-[var(--danger)]/35 bg-[var(--danger)]/8"
          : "bg-[var(--bg)]/65"
      }`}
    >
      {Boolean(meta.tools?.length || notes.length) && (
        <TurnActivity
          messageId={item.id}
          meta={meta}
          notes={notes}
          thoughts={thoughts}
          durationMs={item.latency_ms ?? null}
          endedAt={item.created_at}
        />
      )}
      {answer && <MarkdownView content={answer} />}
      {meta.unsaved && <UnsavedNotice reason={meta.unsaved} text={item.content} />}
      {item.tokens_out > 0 && (
        <div className="text-[10px] tabular-nums text-[var(--fg-subtle)]">
          {item.model}
          {item.latency_ms ? ` · ${(item.latency_ms / 1000).toFixed(1)} s` : ""} · {fmtTok(item.tokens_in)} read, {fmtTok(item.tokens_out)} written
        </div>
      )}
    </div>
  );
}
