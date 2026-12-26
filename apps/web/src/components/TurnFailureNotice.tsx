import { AlertCircle, Clock, RotateCcw } from "lucide-react";
import type { TurnCause, TurnFailure, TurnFix } from "../turnFailure";
import type { ThreadStatePayload } from "../types";
import { formatTimeShort } from "../utils/notifications";
import { CopyButton } from "./CopyButton";

const NEXT_STEP: Partial<Record<TurnCause, { fix: TurnFix; label: string }>> = {
  sign_in: { fix: "providers", label: "Open providers" },
  usage_limit: { fix: "model", label: "Choose another model" },
  model_unavailable: { fix: "model", label: "Choose another model" },
  spending_limit: { fix: "usage", label: "Change the limit" },
  context_full: { fix: "compact", label: "Shorten the conversation" },
  project_settings: { fix: "changes", label: "Open Changes" },
};

const BUTTON = "inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-[12px] font-medium transition active:scale-[0.98] touch:min-h-11";

/** What the person can do while a turn waits for another try. */
export interface Waiting {
  retry: NonNullable<ThreadStatePayload["retry"]>;
  onNow: () => void;
  onStop: () => void;
}

/** Why a reply is missing or incomplete, and what to do about it. Once the conversation went on it is one quiet line. */
export function TurnFailureNotice({
  failure,
  waiting,
  onRetry,
  onOtherModel,
  onFix,
}: {
  failure: TurnFailure;
  /** NB Code goes on by itself, so nothing is asked of the person. */
  waiting?: Waiting;
  onRetry?: () => void;
  onOtherModel?: () => void;
  onFix?: (fix: TurnFix) => void;
}) {
  const fix = onFix && NEXT_STEP[failure.cause];
  const over = !onRetry && !onFix;
  if (waiting) {
    const { retry, onNow, onStop } = waiting;
    const quiet = `${BUTTON} border border-[var(--border-strong)] hover:bg-[var(--surface-hover)]`;
    return (
      <div role="note" data-turn-waits={failure.cause} className="rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] px-3.5 py-3 text-[13px]">
        <div className="flex items-start gap-2">
          <Clock aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-[var(--fg-muted)]" />
          <p className="min-w-0">
            <span className="font-medium">Tries again at <time dateTime={retry.at}>{formatTimeShort(retry.at)}</time></span>
            <span className="block text-[12.5px] text-[var(--fg-muted)]">{retry.reason}</span>
          </p>
        </div>
        <div className="mt-2.5 flex flex-wrap items-center gap-2 ps-6">
          <button type="button" data-try-now="true" onClick={onNow} className={quiet}>
            <RotateCcw className="h-3 w-3" />
            Try now
          </button>
          <button type="button" data-stop-trying="true" onClick={onStop} className={quiet}>Stop</button>
          {onOtherModel && <button type="button" data-turn-other-model="true" onClick={onOtherModel} className={quiet}>With another model</button>}
        </div>
      </div>
    );
  }
  return (
    <div
      role="note"
      data-turn-failure={failure.cause}
      className={over ? "text-[12.5px] text-[var(--fg-muted)]" : "rounded-xl border border-[var(--danger)]/35 bg-[var(--danger)]/8 px-3.5 py-3 text-[13px]"}
    >
      <div className="flex items-start gap-2">
        <AlertCircle aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-[var(--danger)]" />
        <p className={`min-w-0 ${over ? "" : "font-medium"}`}>{failure.reason}</p>
      </div>
      {(fix || onRetry) && (
        <div className="mt-2.5 flex flex-wrap items-center gap-2 ps-6">
          {fix && (
            <button type="button" data-turn-fix={fix.fix} onClick={() => onFix(fix.fix)} className={`${BUTTON} bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110`}>
              {fix.label}
            </button>
          )}
          {onRetry && (
            <button
              type="button"
              data-turn-retry="true"
              onClick={onRetry}
              className={`${BUTTON} ${fix ? "border border-[var(--border-strong)] hover:bg-[var(--surface-hover)]" : "bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110"}`}
            >
              <RotateCcw className="h-3 w-3" />
              Try again
            </button>
          )}
          {onOtherModel && fix?.fix !== "model" && (
            <button type="button" data-turn-other-model="true" onClick={onOtherModel} className={`${BUTTON} border border-[var(--border-strong)] hover:bg-[var(--surface-hover)]`}>
              With another model
            </button>
          )}
        </div>
      )}
      {failure.detail && failure.detail !== failure.reason && (
        <details className={`${over ? "mt-0.5" : "mt-2"} ps-6 text-[12px] text-[var(--fg-muted)]`}>
          <summary className="w-fit cursor-pointer select-none hover:text-[var(--fg)] touch:min-h-11 touch:content-center">Details</summary>
          <div className="mt-1 flex items-start gap-2 rounded-lg bg-[var(--code-bg)] p-2.5">
            <pre className="max-h-48 min-w-0 flex-1 overflow-auto whitespace-pre-wrap font-mono text-[11.5px] [overflow-wrap:anywhere]">{failure.detail}</pre>
            <CopyButton text={failure.detail} title="Copy details" iconOnly className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md hover:bg-[var(--surface-hover)] touch:h-11 touch:w-11" />
          </div>
        </details>
      )}
    </div>
  );
}
