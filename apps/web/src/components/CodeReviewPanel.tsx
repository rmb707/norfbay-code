import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Loader2,
  MessageSquare,
  RotateCcw,
  Send,
  Sparkles,
  X,
} from "lucide-react";
import {
  categoryLabel,
  findingLineLabel,
  severityLabel,
  severityRank,
  summarizeReviewFindings,
  type CodeReview,
  type ProjectReviewSettings,
  type ReviewFinding,
  type ReviewSeverity,
  type Reviewer,
} from "../review/aiReview";
import { formatModelLabel } from "../modelLabels";

export interface ReviewFindingActions {
  onDismiss: (id: string) => void;
  onReopen: (id: string) => void;
  onFix?: (id: string) => void;
  onPostToPr?: (id: string) => void;
  busyId: string | null;
}

const SEVERITY_PILL: Record<ReviewSeverity, string> = {
  critical:
    "border border-[color-mix(in_srgb,var(--danger)_40%,transparent)] bg-[color-mix(in_srgb,var(--danger)_18%,transparent)] text-[var(--danger)]",
  high: "bg-[color-mix(in_srgb,var(--danger)_12%,transparent)] text-[var(--danger)]",
  medium: "bg-[color-mix(in_srgb,var(--warning)_15%,transparent)] text-[var(--warning)]",
  low: "bg-[var(--surface-hover)] text-[var(--fg-muted)]",
};

/** Compact severity-colored count badge shown on file header rows. */
export function ReviewFindingBadge({ findings }: { findings: ReviewFinding[] }) {
  const open = findings.filter((finding) => finding.status === "open");
  if (open.length === 0) return null;
  const worst = open.reduce<ReviewSeverity>(
    (current, item) => (severityRank(item.severity) < severityRank(current) ? item.severity : current),
    "low",
  );
  const label = open.length === 1 ? "1 open finding" : `${open.length} open findings`;
  return (
    <span
      data-ai-file-findings={open.length}
      title={label}
      aria-label={label}
      className={`inline-flex shrink-0 items-center gap-0.5 rounded-full px-1.5 py-0.5 text-[10.5px] font-medium tabular-nums ${SEVERITY_PILL[worst]}`}
    >
      <AlertTriangle aria-hidden="true" className="h-2.5 w-2.5" />
      {open.length}
    </span>
  );
}

/** Which model does the reviews that only some may do. */
export function ReviewerSelect({
  settings,
  disabled,
  onChoose,
}: {
  settings: ProjectReviewSettings;
  disabled?: boolean;
  onChoose: (reviewer: Reviewer) => void;
}) {
  const { reviewer, choices, usual_is_allowed } = settings;
  const key = (it: Reviewer) => JSON.stringify([it.provider_id, it.model]);
  // One that was turned off since is not used either.
  const known = reviewer !== null && choices.some((it) => it.provider_id === reviewer.provider_id);
  const listed = known && choices.some((it) => it.provider_id === reviewer.provider_id && it.models.includes(reviewer.model));
  return (
    <select
      aria-label="Model for reviews"
      data-ai-reviewer="true"
      disabled={disabled || (choices.length === 0 && !known)}
      value={known ? key(reviewer) : ""}
      onChange={(e) => {
        const [provider_id, model] = e.target.value ? (JSON.parse(e.target.value) as [string, string]) : ["", ""];
        onChoose({ provider_id, model });
      }}
      className="h-8 min-w-0 max-w-56 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2 text-[12px] text-[var(--fg)] outline-none focus:border-[var(--accent)] disabled:opacity-45 touch:h-11"
    >
      <option value="">{usual_is_allowed ? "Usual model" : "Choose a model"}</option>
      {known && !listed && <option value={key(reviewer)}>{formatModelLabel(reviewer.model)}</option>}
      {choices.map((it) => (
        <optgroup key={it.provider_id} label={it.name}>
          {it.models.map((model) => (
            <option key={model} value={key({ provider_id: it.provider_id, model })}>
              {formatModelLabel(model)}
            </option>
          ))}
        </optgroup>
      ))}
    </select>
  );
}

export interface CodeReviewBarProps {
  mode?: "changes" | "pr";
  settings: ProjectReviewSettings | null;
  onChooseReviewer: (reviewer: Reviewer) => void;
  review: CodeReview | null;
  findings: ReviewFinding[];
  openFindings: ReviewFinding[];
  running: boolean;
  error: string;
  notice: string;
  activeIndex: number;
  showDismissed: boolean;
  onToggleShowDismissed: () => void;
  onRun: () => void;
  onStep: (dir: 1 | -1) => void;
  onDismissError?: () => void;
  onDismissNotice?: () => void;
}

export function CodeReviewBar({
  mode = "changes",
  settings,
  onChooseReviewer,
  review,
  findings,
  openFindings,
  running,
  error,
  notice,
  activeIndex,
  showDismissed,
  onToggleShowDismissed,
  onRun,
  onStep,
  onDismissError,
  onDismissNotice,
}: CodeReviewBarProps) {
  const dismissedCount = findings.filter((finding) => finding.status === "dismissed").length;
  const isClean = review !== null && openFindings.length === 0;
  const summary = review ? summarizeReviewFindings(review.findings, review.filtered_nits) : "";
  const runLabel = mode === "pr" ? "Review PR" : "Review changes";

  return (
    <div
      role="region"
      aria-label="Code review"
      data-ai-review-bar="true"
      className="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 py-2 text-[12px] text-[var(--fg)]"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          data-ai-review-run="true"
          disabled={running}
          onClick={onRun}
          className="inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg bg-[var(--accent)] px-2.5 text-[12px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-55 touch:h-11 touch:min-h-11"
        >
          {running ? (
            <Loader2 aria-hidden="true" className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <Sparkles aria-hidden="true" className="h-3.5 w-3.5" />
          )}
          {running ? "Reviewing…" : runLabel}
        </button>
        {settings?.is_strict && <ReviewerSelect settings={settings} disabled={running} onChoose={onChooseReviewer} />}

        {review && (
          <span
            data-ai-review-summary="true"
            data-ai-review-empty={isClean ? "true" : undefined}
            className={`inline-flex min-w-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11.5px] font-medium tabular-nums ${
              isClean
                ? "border-[color-mix(in_srgb,var(--success)_35%,transparent)] bg-[color-mix(in_srgb,var(--success)_10%,transparent)] text-[var(--success)]"
                : "border-[var(--border-strong)] bg-[var(--bg)] text-[var(--fg-muted)]"
            }`}
          >
            {isClean && <CheckCircle2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />}
            <span className="truncate">{summary}</span>
          </span>
        )}

        {openFindings.length > 0 && (
          <div className="ml-auto flex items-center gap-1">
            <span className="tabular-nums text-[11.5px] text-[var(--fg-muted)]">
              {activeIndex >= 0 ? activeIndex + 1 : 0} / {openFindings.length}
            </span>
            <button
              type="button"
              data-ai-review-prev="true"
              aria-label="Previous finding"
              title="Previous finding ([)"
              onClick={() => onStep(-1)}
              className="nb-tool-btn border border-[var(--border)] bg-[var(--bg)] touch:h-11 touch:min-h-11 touch:min-w-11"
            >
              <ChevronUp aria-hidden="true" className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              data-ai-review-next="true"
              aria-label="Next finding"
              title="Next finding (])"
              onClick={() => onStep(1)}
              className="nb-tool-btn border border-[var(--border)] bg-[var(--bg)] touch:h-11 touch:min-h-11 touch:min-w-11"
            >
              <ChevronDown aria-hidden="true" className="h-3.5 w-3.5" />
            </button>
          </div>
        )}
      </div>

      {review && review.left_out > 0 && (
        <p data-ai-review-left-out="true" className="px-0.5 text-[11.5px] text-[var(--fg-muted)]">
          {review.left_out === 1 ? "1 file was" : `${review.left_out} files were`} too long to review in full.
        </p>
      )}

      {dismissedCount > 0 && (
        <button
          type="button"
          data-ai-review-dismissed-toggle="true"
          aria-pressed={showDismissed}
          onClick={onToggleShowDismissed}
          className="inline-flex h-6 items-center rounded-md px-2 text-[11.5px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:min-h-11"
        >
          {showDismissed ? "Hide dismissed" : `Show dismissed (${dismissedCount})`}
        </button>
      )}

      {error && (
        <div
          role="alert"
          data-ai-review-error="true"
          className="flex items-start gap-1.5 rounded-lg border border-[color-mix(in_srgb,var(--danger)_35%,transparent)] bg-[color-mix(in_srgb,var(--danger)_10%,transparent)] px-2.5 py-1.5 text-[11.5px] text-[var(--fg)]"
        >
          <AlertTriangle aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--danger)]" />
          <p className="min-w-0 flex-1 break-words">{error}</p>
          {onDismissError && (
            <button
              type="button"
              aria-label="Dismiss error"
              onClick={onDismissError}
              className="nb-tool-btn !h-6 !min-w-6 touch:!h-11 touch:!min-w-11"
            >
              <X aria-hidden="true" className="h-3 w-3" />
            </button>
          )}
        </div>
      )}

      {notice && (
        <div
          role="status"
          data-ai-review-notice="true"
          className="flex items-center gap-1.5 px-0.5 text-[11.5px] text-[var(--fg-muted)]"
        >
          <CheckCircle2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          <span className="min-w-0 flex-1 break-words">{notice}</span>
          {onDismissNotice && (
            <button
              type="button"
              aria-label="Dismiss status"
              onClick={onDismissNotice}
              className="nb-tool-btn !h-6 !min-w-6 touch:!h-11 touch:!min-w-11"
            >
              <X aria-hidden="true" className="h-3 w-3" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

export interface ReviewFindingCardProps {
  finding: ReviewFinding;
  active?: boolean;
  prUrl?: string | null;
  actions: ReviewFindingActions;
}

export function ReviewFindingCard({ finding, active = false, prUrl, actions }: ReviewFindingCardProps) {
  const busy = actions.busyId === finding.id;
  const isOpen = finding.status === "open";
  const lineText = findingLineLabel(finding);

  return (
    <article
      data-ai-finding={finding.id}
      data-severity={finding.severity}
      data-status={finding.status}
      tabIndex={-1}
      aria-label={`${severityLabel(finding.severity)} ${categoryLabel(finding.category)}: ${finding.title}`}
      className={`max-w-2xl rounded-xl border bg-[var(--surface-elevated)] p-2.5 font-sans text-[12px] leading-normal text-[var(--fg)] transition focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent)] ${
        active
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/40"
          : "border-[var(--border-strong)]"
      } ${finding.status === "dismissed" ? "opacity-75" : ""}`}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <span
          className={`inline-flex items-center rounded-full px-2 py-0.5 text-[10.5px] font-semibold ${SEVERITY_PILL[finding.severity]}`}
        >
          {severityLabel(finding.severity)}
        </span>
        <span className="inline-flex items-center rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--fg-muted)]">
          {categoryLabel(finding.category)}
        </span>
        <span className="font-mono text-[10.5px] tabular-nums text-[var(--fg-subtle)]">{lineText}</span>
        {finding.status === "fixed" && (
          <span className="inline-flex items-center gap-0.5 text-[10.5px] font-medium text-[var(--success)]">
            <Check aria-hidden="true" className="h-3 w-3" />
            Fixed
          </span>
        )}
        {finding.status === "dismissed" && (
          <span className="text-[10.5px] font-medium text-[var(--fg-subtle)]">Dismissed</span>
        )}
        {finding.posted_at && (
          <span
            data-ai-finding-posted="true"
            className="ml-auto inline-flex items-center gap-0.5 text-[10.5px] font-medium text-[var(--success)]"
          >
            <Check aria-hidden="true" className="h-3 w-3" />
            Posted to PR
          </span>
        )}
      </div>

      <p className="mt-1.5 font-semibold text-[var(--fg)] [overflow-wrap:anywhere]">{finding.title}</p>
      <p className="mt-1 whitespace-pre-wrap text-[var(--fg-muted)] [overflow-wrap:anywhere]">
        {finding.explanation}
      </p>

      {finding.suggested_patch && finding.suggested_patch.trim() && (
        <details open className="mt-2">
          <summary className="cursor-pointer select-none text-[11px] font-medium text-[var(--fg-muted)] hover:text-[var(--fg)] touch:flex touch:min-h-11 touch:items-center">
            Suggested change
          </summary>
          <pre className="mt-1 max-h-48 overflow-auto rounded-lg border border-[var(--border)] bg-[var(--code-bg)] p-2 font-mono text-[11px] leading-[1.5] text-[var(--fg)]">
            <code>{finding.suggested_patch}</code>
          </pre>
        </details>
      )}

      <div className="mt-2 flex flex-wrap items-center gap-1.5">
        {actions.onFix && isOpen && (
          <button
            type="button"
            data-ai-finding-fix="true"
            disabled={busy}
            onClick={() => actions.onFix?.(finding.id)}
            className="inline-flex h-7 items-center justify-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-45 touch:h-11 touch:min-h-11"
          >
            {busy ? (
              <Loader2 aria-hidden="true" className="h-3 w-3 animate-spin" />
            ) : (
              <Send aria-hidden="true" className="h-3 w-3" />
            )}
            Fix in thread
          </button>
        )}

        <button
          type="button"
          data-ai-finding-dismiss="true"
          disabled={busy}
          onClick={() => (isOpen ? actions.onDismiss(finding.id) : actions.onReopen(finding.id))}
          className="inline-flex h-7 items-center justify-center gap-1 rounded-md px-2.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45 touch:h-11 touch:min-h-11"
        >
          {isOpen ? (
            <X aria-hidden="true" className="h-3 w-3" />
          ) : (
            <RotateCcw aria-hidden="true" className="h-3 w-3" />
          )}
          {isOpen ? "Dismiss" : "Reopen"}
        </button>

        {prUrl && actions.onPostToPr && !finding.posted_at && isOpen && (
          <button
            type="button"
            data-ai-finding-post-pr="true"
            disabled={busy}
            onClick={() => actions.onPostToPr?.(finding.id)}
            className="inline-flex h-7 items-center justify-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--accent)] transition hover:bg-[var(--surface-hover)] disabled:opacity-45 touch:h-11 touch:min-h-11"
          >
            <MessageSquare aria-hidden="true" className="h-3 w-3" />
            Post to PR
          </button>
        )}
      </div>
    </article>
  );
}
