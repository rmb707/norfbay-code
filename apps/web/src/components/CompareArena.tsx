import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Coins,
  ExternalLink,
  FileDiff,
  GitBranch,
  Loader2,
  Play,
  RefreshCw,
  Trophy,
  X,
  XCircle,
} from "lucide-react";
import { useEffect, useState } from "react";
import { ApiError, errorText } from "../api";
import type { Thread } from "../types";
import { WhatItDoes } from "../actions/WhatItDoes";
import { cancelInnermost, useModalDialog } from "../hooks/useModalDialog";
import { formatModelLabel, formatProviderName } from "../modelLabels";

export type ArenaStatus = "running" | "ready" | "picked";
export type ArenaCheckStatus = "none" | "running" | "passed" | "failed";
export type ArenaCandidateOutcome = "pending" | "winner" | "loser";

export interface ArenaCandidateCheck {
  status: ArenaCheckStatus;
  exit_code: number | null;
  output: string;
  duration_ms: number | null;
  /** What it would run, when that waits for a yes because the files came from outside. */
  asks: { command: string; folder: string; runs: string | null; digest: string } | null;
}

export interface ArenaCandidateMatrix {
  thread_id: string;
  provider_id: string;
  model: string;
  effort: string;
  position: number;
  outcome: ArenaCandidateOutcome;
  live_status: string;
  elapsed_ms: number;
  tokens_in: number;
  tokens_out: number;
  cached_tokens: number;
  estimated_cost_usd: number | null;
  branch: string | null;
  worktree_path: string | null;
  worktree_exists: boolean;
  files_changed: string[];
  lines_added: number;
  lines_deleted: number;
  diff_preview: string;
  diff_truncated: boolean;
  assistant_summary: string;
  check: ArenaCandidateCheck;
}

export interface ArenaMatrix {
  id: string;
  project_id: string;
  source_thread_id: string | null;
  prompt: string;
  base_branch: string;
  base_sha: string;
  verify_cmd: string | null;
  winner_thread_id: string | null;
  status: ArenaStatus;
  merged_commit: string | null;
  candidates: ArenaCandidateMatrix[];
  /** What merging one brings along, when not all of it is the person's. */
  outside: { into: string; into_chat: boolean; pull_request: number | null; by: string | null } | null;
  created_at: string;
  updated_at: string;
}

export interface ArenaPickResult {
  /** Copies that could not be deleted, and why. */
  left_over: string[];
  /** Threads whose copies were deleted, as they were before. */
  discarded: Thread[];
}

export interface CompareArenaProps {
  arena: ArenaMatrix;
  loading?: boolean;
  onRefresh: () => void;
  /** `digest` is a yes to what `asks` showed for that thread. */
  onRunCheck: (verifyCmd?: string, threadId?: string, digest?: string) => Promise<void>;
  onPickWinner: (req: {
    winner_thread_id: string;
    merge_into_source: boolean;
    cleanup_losers: boolean;
    /** The branch that the box named, which is a yes to merging files from outside into it. */
    outside_into?: string;
  }) => Promise<ArenaPickResult>;
  onOpenThread: (threadId: string) => void;
  onClose: () => void;
}

/** Formats elapsed time in milliseconds for arena cards. */
export function formatArenaDuration(ms: number): string {
  const safe = Number.isFinite(ms) ? Math.max(0, ms) : 0;
  if (safe < 1000) return `${Math.round(safe)}ms`;
  if (safe < 60_000) return `${(safe / 1000).toFixed(1)}s`;
  const totalSeconds = Math.floor(safe / 1000);
  if (totalSeconds < 3600) {
    return `${Math.floor(totalSeconds / 60)}m ${totalSeconds % 60}s`;
  }
  return `${Math.floor(totalSeconds / 3600)}h ${Math.floor((totalSeconds % 3600) / 60)}m`;
}

/** Formats an estimated USD cost for display in arena metrics. */
export function formatArenaCost(usd: number | null | undefined): string {
  if (usd == null || !Number.isFinite(usd) || usd < 0) return "—";
  if (usd === 0) return "$0.00";
  if (usd < 0.01) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
}

/** Says where a winner goes, and whose work goes along when it isn't only the person's. */
export function mergeLabel(outside: ArenaMatrix["outside"]): string {
  if (!outside) return "Merge it into the project";
  const { into, into_chat, pull_request, by } = outside;
  const whose = pull_request ? `pull request #${pull_request}${by ? ` by ${by}` : ""}` : null;
  if (into_chat) return whose ? `Merge it into ${into}, the branch of ${whose}` : `Merge it into ${into}, the branch of the chat it came from`;
  // The project's folder can be on no branch.
  const where = into || "the project";
  return whose ? `Merge it into ${where}, with the commits of ${whose}` : `Merge it into ${where}, with files that didn't all come from you`;
}

function formatTokenCount(count: number): string {
  const safe = Number.isFinite(count) ? Math.max(0, Math.round(count)) : 0;
  if (safe >= 1_000_000) return `${(safe / 1_000_000).toFixed(1)}M`;
  if (safe >= 1_000) return `${(safe / 1_000).toFixed(1)}k`;
  return String(safe);
}

function candidateBadge(c: ArenaCandidateMatrix): { label: string; className: string } {
  if (c.outcome === "winner") {
    return {
      label: "Chosen",
      className: "border-[var(--success)]/35 bg-[var(--success)]/12 text-[var(--success)]",
    };
  }
  const live = c.live_status.trim().toLowerCase();
  if (live === "error" || live === "failed") {
    return {
      label: "Error",
      className: "border-[var(--danger)]/35 bg-[var(--danger)]/12 text-[var(--danger)]",
    };
  }
  if (live === "working" || live === "running" || live === "streaming") {
    return {
      label: "Working",
      className: "border-[var(--warning)]/35 bg-[var(--warning)]/12 text-[var(--warning)]",
    };
  }
  const said: Record<string, string> = { approval: "Needs approval", input: "Has a question", idle: "Not started" };
  return {
    label: said[live] ?? "Done",
    className: "border-[var(--border-strong)] bg-[var(--bg)] text-[var(--fg-muted)]",
  };
}

function checkPillMeta(status: ArenaCheckStatus): { label: string; className: string } {
  switch (status) {
    case "passed":
      return {
        label: "Passed",
        className: "border-[var(--success)]/35 bg-[var(--success)]/12 text-[var(--success)]",
      };
    case "failed":
      return {
        label: "Failed",
        className: "border-[var(--danger)]/35 bg-[var(--danger)]/12 text-[var(--danger)]",
      };
    case "running":
      return {
        label: "Running",
        className: "border-[var(--warning)]/35 bg-[var(--warning)]/12 text-[var(--warning)]",
      };
    default:
      return {
        label: "No check",
        className: "border-[var(--border)] bg-[var(--bg)] text-[var(--fg-subtle)]",
      };
  }
}

function gridColsClass(count: number): string {
  if (count <= 1) return "grid-cols-1";
  if (count === 2) return "grid-cols-1 md:grid-cols-2";
  if (count === 3) return "grid-cols-1 md:grid-cols-2 xl:grid-cols-3";
  return "grid-cols-1 md:grid-cols-2 xl:grid-cols-4";
}

function diffLineColor(line: string): string | undefined {
  if (line.startsWith("@@")) return "var(--accent)";
  if (line.startsWith("+") && !line.startsWith("+++")) return "var(--success)";
  if (line.startsWith("-") && !line.startsWith("---")) return "var(--danger)";
  return undefined;
}

export function CompareArena({
  arena,
  loading = false,
  onRefresh,
  onRunCheck,
  onPickWinner,
  onOpenThread,
  onClose,
}: CompareArenaProps) {
  const dialogRef = useModalDialog({ onClose: () => cancelInnermost(dialogRef.current) || onClose() });
  const [verifyCmd, setVerifyCmd] = useState(arena.verify_cmd ?? "");
  // Until someone chooses. What didn't all come from them isn't merged unless they say so, and only where they were told.
  const merging = `${arena.id} ${arena.outside?.into ?? ""}`;
  const [chosen, setChosen] = useState<{ merging: string; on: boolean } | null>(null);
  const mergeIntoSource = chosen?.merging === merging ? chosen.on : !arena.outside;
  const [cleanupLosers, setCleanupLosers] = useState(true);
  const [runningChecks, setRunningChecks] = useState(false);
  const [pickingId, setPickingId] = useState<string | null>(null);
  const [pickError, setPickError] = useState<{ error: string; conflicts: string[] } | null>(null);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [openChecks, setOpenChecks] = useState<Record<string, boolean>>({});
  const [openDiffs, setOpenDiffs] = useState<Record<string, boolean>>({});

  useEffect(() => {
    setVerifyCmd(arena.verify_cmd ?? "");
  }, [arena.id, arena.verify_cmd]);

  const winner = arena.winner_thread_id
    ? arena.candidates.find((c) => c.thread_id === arena.winner_thread_id) ?? null
    : null;

  const sortedCandidates = arena.candidates.slice().sort((a, b) => a.position - b.position);

  const handleRunChecks = async (yes?: { threadId: string; command: string; digest: string }) => {
    setRunningChecks(true);
    setCheckError(null);
    try {
      await onRunCheck(yes?.command ?? (verifyCmd.trim() || undefined), yes?.threadId, yes?.digest);
    } catch (e) {
      setCheckError(errorText(e));
    } finally {
      setRunningChecks(false);
    }
  };

  const handlePick = async (threadId: string) => {
    setPickingId(threadId);
    setPickError(null);
    try {
      await onPickWinner({
        winner_thread_id: threadId,
        merge_into_source: mergeIntoSource,
        cleanup_losers: cleanupLosers,
        ...(mergeIntoSource && arena.outside ? { outside_into: arena.outside.into } : {}),
      });
    } catch (e) {
      const said = e instanceof ApiError ? (e.body as { conflicts?: string[] } | null) : null;
      setPickError({ error: errorText(e), conflicts: said?.conflicts ?? [] });
    } finally {
      setPickingId(null);
    }
  };

  return (
    <div className="nb-overlay flex items-center justify-center p-2 sm:p-4">
    <div
      ref={dialogRef}
      role="dialog"
      aria-modal="true"
      aria-label="Compare results"
      tabIndex={-1}
      data-compare-arena="true"
      className="nb-pop flex max-h-full w-full min-w-0 max-w-7xl flex-col gap-3 overflow-y-auto rounded-[22px] border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] p-3.5 text-[var(--fg)] shadow-2xl focus:outline-none sm:p-4"
    >
      <header className="flex flex-wrap items-start justify-between gap-2 border-b border-[var(--border)] pb-3">
        <div className="min-w-0 flex-1 basis-52 space-y-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-[15px] font-semibold tracking-[-0.02em] text-[var(--fg)]">
              Compare results
            </h2>
            <span className="inline-flex items-center gap-1 rounded-full border border-[var(--border-strong)] bg-[var(--bg)] px-2 py-0.5 font-mono text-[11px] text-[var(--fg-muted)]">
              <GitBranch className="h-3 w-3 shrink-0" aria-hidden="true" />
              <span className="max-w-[180px] truncate">{arena.base_branch}</span>
              <span className="text-[var(--fg-subtle)]">{arena.base_sha.slice(0, 7)}</span>
            </span>
          </div>
          <p className="line-clamp-2 text-[12.5px] leading-relaxed text-[var(--fg-muted)]" title={arena.prompt}>
            {arena.prompt}
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button
            type="button"
            disabled={loading}
            onClick={onRefresh}
            aria-label="Refresh"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          </button>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close"
            className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--bg)] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </header>

      <div className="flex flex-col gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2.5 lg:flex-row lg:items-center lg:justify-between">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
          <input
            type="text"
            data-arena-verify-input="true"
            value={verifyCmd}
            onChange={(e) => setVerifyCmd(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !runningChecks) {
                e.preventDefault();
                void handleRunChecks();
              }
            }}
            placeholder="A command to check each result, such as npm test"
            aria-label="Check"
            className="min-w-0 flex-1 basis-48 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-1.5 font-mono text-[12px] text-[var(--fg)] outline-none placeholder:font-sans placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)]"
          />
          <button
            type="button"
            data-arena-run-check="true"
            disabled={runningChecks || !verifyCmd.trim()}
            onClick={() => void handleRunChecks()}
            className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-50"
          >
            {runningChecks ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Play className="h-3.5 w-3.5" />
            )}
            Run checks
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-[12px] text-[var(--fg-muted)]">
          <label className="inline-flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              data-arena-merge-toggle="true"
              checked={mergeIntoSource}
              onChange={(e) => setChosen({ merging, on: e.target.checked })}
              className="h-3.5 w-3.5 shrink-0 accent-[var(--accent)]"
            />
            <span className="min-w-0 [overflow-wrap:anywhere]">{mergeLabel(arena.outside)}</span>
          </label>
          <label className="inline-flex cursor-pointer items-center gap-1.5">
            <input
              type="checkbox"
              data-arena-cleanup-toggle="true"
              checked={cleanupLosers}
              onChange={(e) => setCleanupLosers(e.target.checked)}
              className="h-3.5 w-3.5 accent-[var(--accent)]"
            />
            <span>Delete the other copies</span>
          </label>
        </div>
      </div>

      {checkError && (
        <div role="alert" className="rounded-xl border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2 text-[12px] text-[var(--danger)]">
          {checkError}
        </div>
      )}

      {pickError && (
        <div
          data-arena-conflict="true"
          role="alert"
          className="space-y-1.5 rounded-xl border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2.5 text-[12px] text-[var(--danger)]"
        >
          <div className="flex items-start gap-2 font-medium">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <span>{pickError.error}</span>
          </div>
          {pickError.conflicts.length > 0 && (
            <ul className="list-disc space-y-0.5 pl-6 font-mono text-[11px]">
              {pickError.conflicts.map((file) => (
                <li key={file} className="break-all">
                  {file}
                </li>
              ))}
            </ul>
          )}
          <p className="pl-6 text-[var(--fg-muted)]">Nothing was deleted.</p>
        </div>
      )}

      {arena.status === "picked" && (
        <div
          data-arena-picked="true"
          className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--success)]/35 bg-[var(--success)]/12 px-3 py-2 text-[12.5px] text-[var(--success)]"
        >
          <Trophy className="h-4 w-4 shrink-0" aria-hidden="true" />
          <span className="font-medium">
            Chosen: {winner ? formatModelLabel(winner.model) : arena.winner_thread_id}
          </span>
          {arena.merged_commit && (
            <span className="rounded-md border border-[var(--success)]/30 bg-[var(--bg)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--fg)]">
              {arena.merged_commit.slice(0, 8)}
            </span>
          )}
        </div>
      )}

      <div className={`grid gap-3 ${gridColsClass(sortedCandidates.length)}`}>
        {sortedCandidates.map((c) => {
          const badge = candidateBadge(c);
          const checkMeta = checkPillMeta(c.check.status);
          const checkExpanded = Boolean(openChecks[c.thread_id]);
          const diffExpanded = Boolean(openDiffs[c.thread_id]);
          // NB Code was closed before it was through with the others. Choosing it again does the rest.
          const unfinished = c.thread_id === arena.winner_thread_id && arena.candidates.some((other) => other.thread_id !== c.thread_id && other.outcome === "pending");
          const pickDisabled =
            pickingId !== null ||
            (arena.status === "picked" && !unfinished) ||
            arena.candidates.some((other) => other.check.status === "running") ||
            c.live_status === "working" ||
            c.live_status === "approval";

          return (
            <article
              key={c.thread_id}
              data-arena-candidate={c.thread_id}
              className={`flex min-w-0 flex-col gap-3 rounded-xl border bg-[var(--bg)] p-3 ${
                c.outcome === "winner"
                  ? "border-[var(--success)]/50"
                  : "border-[var(--border-strong)]"
              }`}
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0 flex-1">
                  <h3 className="truncate text-[13.5px] font-semibold text-[var(--fg)]">
                    {formatModelLabel(c.model)}
                  </h3>
                  <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--fg-subtle)]">
                    <span>{formatProviderName(c.provider_id)}</span>
                    {c.effort && (
                      <span className="rounded border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 capitalize text-[var(--fg-muted)]">
                        {c.effort}
                      </span>
                    )}
                  </div>
                </div>
                <span
                  className={`inline-flex shrink-0 items-center rounded-full border px-2 py-0.5 text-[11px] font-medium ${badge.className}`}
                >
                  {badge.label}
                </span>
              </div>

              <div className="grid grid-cols-2 gap-1.5 text-[11.5px]">
                <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1.5">
                  <div className="flex items-center gap-1 text-[10.5px] text-[var(--fg-subtle)]">
                    <Clock className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span>Time</span>
                  </div>
                  <div className="mt-0.5 font-medium tabular-nums text-[var(--fg)]">
                    {formatArenaDuration(c.elapsed_ms)}
                  </div>
                </div>
                <div
                  className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1.5"
                  title={`In: ${c.tokens_in}, Out: ${c.tokens_out}, Cached: ${c.cached_tokens}`}
                >
                  <div className="flex items-center gap-1 text-[10.5px] text-[var(--fg-subtle)]">
                    <Coins className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span>Tokens · Cost</span>
                  </div>
                  <div className="mt-0.5 truncate font-medium tabular-nums text-[var(--fg)]">
                    {formatTokenCount(c.tokens_in + c.tokens_out)} · {formatArenaCost(c.estimated_cost_usd)}
                  </div>
                </div>
                <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1.5">
                  <div className="flex items-center gap-1 text-[10.5px] text-[var(--fg-subtle)]">
                    <FileDiff className="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span>Lines</span>
                  </div>
                  <div className="mt-0.5 font-mono text-[11.5px] font-medium tabular-nums">
                    <span className="text-[var(--success)]">+{c.lines_added}</span>
                    <span className="px-1 text-[var(--fg-subtle)]">/</span>
                    <span className="text-[var(--danger)]">-{c.lines_deleted}</span>
                  </div>
                </div>
                <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1.5">
                  <div className="text-[10.5px] text-[var(--fg-subtle)]">Changed</div>
                  <div className="mt-0.5 font-medium tabular-nums text-[var(--fg)]">
                    {c.files_changed.length} {c.files_changed.length === 1 ? "file" : "files"}
                  </div>
                </div>
              </div>

              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center justify-between gap-1.5">
                  <button
                    type="button"
                    disabled={!c.check.output}
                    onClick={() =>
                      setOpenChecks((prev) => ({
                        ...prev,
                        [c.thread_id]: !prev[c.thread_id],
                      }))
                    }
                    className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium transition disabled:cursor-default ${checkMeta.className}`}
                  >
                    {c.check.status === "passed" && <CheckCircle2 className="h-3 w-3" aria-hidden="true" />}
                    {c.check.status === "failed" && <XCircle className="h-3 w-3" aria-hidden="true" />}
                    {c.check.status === "running" && <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />}
                    <span>{checkMeta.label}</span>
                    {c.check.duration_ms != null && (
                      <span className="opacity-75">{formatArenaDuration(c.check.duration_ms)}</span>
                    )}
                    {c.check.output &&
                      (checkExpanded ? (
                        <ChevronDown className="h-3 w-3" aria-hidden="true" />
                      ) : (
                        <ChevronRight className="h-3 w-3" aria-hidden="true" />
                      ))}
                  </button>
                  {!c.worktree_exists && (
                    <span className="text-[10.5px] text-[var(--fg-subtle)]">Its copy is gone</span>
                  )}
                </div>

                {checkExpanded && c.check.output && (
                  <pre className="max-h-40 overflow-auto rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2 font-mono text-[10.5px] leading-relaxed text-[var(--fg-muted)] whitespace-pre-wrap break-words">
                    {c.check.exit_code != null ? `Exit code: ${c.check.exit_code}\n` : ""}
                    {c.check.output}
                  </pre>
                )}

                {c.check.asks && (
                  <div role="group" aria-label={`Check ${formatModelLabel(c.model)}?`} data-arena-check-asks={c.thread_id} className="space-y-2 rounded-lg border border-[var(--warning)]/40 bg-[var(--warning)]/10 p-2.5 text-[11.5px]">
                    <p className="text-[var(--fg-muted)]">
                      The check hasn't run. The files here didn't all come from you, and they can change what it does. So you're asked for each copy.
                    </p>
                    <WhatItDoes {...c.check.asks} />
                    <div className="flex justify-end">
                      <button
                        type="button"
                        disabled={runningChecks}
                        onClick={() => c.check.asks && void handleRunChecks({ threadId: c.thread_id, ...c.check.asks })}
                        className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-50"
                      >
                        <Play className="h-3.5 w-3.5" aria-hidden="true" />
                        Run it
                      </button>
                    </div>
                  </div>
                )}
              </div>

              {c.assistant_summary.trim() && (
                <p className="line-clamp-4 flex-1 text-[12px] leading-relaxed text-[var(--fg-muted)]">
                  {c.assistant_summary}
                </p>
              )}

              {c.diff_preview && (
                <div className="space-y-1.5">
                  <button
                    type="button"
                    onClick={() =>
                      setOpenDiffs((prev) => ({
                        ...prev,
                        [c.thread_id]: !prev[c.thread_id],
                      }))
                    }
                    className="inline-flex items-center gap-1 rounded-md px-1 py-0.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                  >
                    {diffExpanded ? (
                      <ChevronDown className="h-3.5 w-3.5" />
                    ) : (
                      <ChevronRight className="h-3.5 w-3.5" />
                    )}
                    <span>Changes</span>
                  </button>

                  {diffExpanded && (
                    <div
                      data-arena-diff={c.thread_id}
                      className="max-h-56 overflow-auto rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2 font-mono text-[10.5px] leading-relaxed"
                    >
                      {c.diff_preview.split("\n").map((line, i) => (
                        <div
                          key={i}
                          className="whitespace-pre"
                          style={{ color: diffLineColor(line) ?? "var(--fg-muted)" }}
                        >
                          {line || " "}
                        </div>
                      ))}
                      {c.diff_truncated && (
                        <div className="mt-1 border-t border-[var(--border)] pt-1 font-sans text-[10.5px] text-[var(--fg-subtle)]">
                          The rest is not shown here.
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              <div className="mt-auto flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-2.5">
                <button
                  type="button"
                  onClick={() => onOpenThread(c.thread_id)}
                  className="inline-flex flex-1 items-center justify-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-1.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)]"
                >
                  <ExternalLink className="h-3.5 w-3.5 shrink-0" />
                  <span>Open thread</span>
                </button>
                <button
                  type="button"
                  data-arena-pick={c.thread_id}
                  disabled={pickDisabled}
                  onClick={() => void handlePick(c.thread_id)}
                  className="inline-flex flex-1 items-center justify-center gap-1 rounded-lg bg-[var(--accent)] px-2.5 py-1.5 text-[12px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
                >
                  {pickingId === c.thread_id ? (
                    <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
                  ) : (
                    <Check className="h-3.5 w-3.5 shrink-0" />
                  )}
                  <span>{unfinished ? "Put the others away" : "Choose this one"}</span>
                </button>
              </div>
            </article>
          );
        })}
      </div>
    </div>
    </div>
  );
}
