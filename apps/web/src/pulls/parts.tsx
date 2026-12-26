import { useState, type ReactNode } from "react";
import { CircleAlert, CircleCheck, CircleDashed, CircleDot, CircleMinus, CircleSlash, CircleX, Loader2, RefreshCw, Terminal } from "lucide-react";
import { MarkdownView, WorkspaceRoot } from "../components/MarkdownView";
import type { CheckState, HostProblem } from "./pulls";

export const PRIMARY =
  "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-[12.5px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-45 touch:h-11";
export const SECONDARY =
  "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-45 touch:h-11";
export const QUIET =
  "inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[12px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45 touch:h-11";
export const FIELD =
  "w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-[12.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none";

export const CHECK_WORDS: Record<CheckState, { label: string; tone: string; icon: typeof CircleX }> = {
  failed: { label: "Failed", tone: "text-[var(--danger)]", icon: CircleX },
  running: { label: "Running", tone: "text-[var(--accent)]", icon: CircleDot },
  waiting: { label: "Waits for approval", tone: "text-[var(--warning)]", icon: CircleDashed },
  cancelled: { label: "Canceled", tone: "text-[var(--fg-subtle)]", icon: CircleSlash },
  passed: { label: "Passed", tone: "text-[var(--success)]", icon: CircleCheck },
  skipped: { label: "Skipped", tone: "text-[var(--fg-subtle)]", icon: CircleMinus },
};

/** Text somebody else wrote. It's formatted, but shows no files of this computer and runs nothing. */
export function Outside({ children }: { children: string }) {
  return (
    <WorkspaceRoot.Provider value={null}>
      <div className="[overflow-wrap:anywhere] [&>div]:space-y-2 [&>div]:text-[12.5px] [&>div]:leading-[1.6]">
        <MarkdownView content={children} />
      </div>
    </WorkspaceRoot.Provider>
  );
}

/** Says why a site can't be used, with the one thing that helps. */
export function ProblemNote({ problem, onRetry, onConnect, busy }: { problem: HostProblem; onRetry?: () => void; onConnect?: () => void; busy?: boolean }) {
  const until = problem.retryAt && new Date(problem.retryAt).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  return (
    <div data-pull-problem={problem.kind ?? "other"} role="alert" className="px-5 py-9 text-center text-[12.5px] text-[var(--fg-muted)]">
      <CircleAlert className="mx-auto mb-2.5 h-5 w-5 text-[var(--fg-subtle)]" aria-hidden="true" />
      <p className="mx-auto max-w-sm break-words leading-relaxed text-[var(--fg)]">
        {problem.text}
        {until && ` It works again at ${until}.`}
      </p>
      {problem.command && (
        <code className="mt-3 inline-block max-w-full rounded-md bg-[var(--code-bg)] px-2 py-1 font-mono text-[11.5px] [overflow-wrap:anywhere]">{problem.command}</code>
      )}
      <div className="mt-3.5 flex flex-wrap justify-center gap-2">
        {problem.command && (
          <button
            type="button"
            onClick={() => window.dispatchEvent(new CustomEvent("nb-terminal-run", { detail: { command: problem.command } }))}
            className={PRIMARY}
          >
            <Terminal className="h-3.5 w-3.5" />
            Open in the terminal
          </button>
        )}
        {onConnect && problem.kind === "signed_out" && !problem.command && (
          <button type="button" onClick={onConnect} className={PRIMARY}>
            Open settings
          </button>
        )}
        {onRetry && (
          <button type="button" disabled={busy} onClick={onRetry} className={SECONDARY}>
            {busy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
            Try again
          </button>
        )}
      </div>
    </div>
  );
}

export function Failure({ children }: { children: ReactNode }) {
  return (
    <p role="alert" className="break-words rounded-lg bg-[color-mix(in_srgb,var(--danger)_11%,transparent)] px-2.5 py-2 text-[12px] text-[var(--danger)]">
      {children}
    </p>
  );
}

/** A box to write in, with one button. Keeps the text when sending fails. */
export function WriteBox({
  label,
  placeholder,
  button,
  busy,
  autoFocus,
  onSend,
  onCancel,
}: {
  label: string;
  placeholder: string;
  button: string;
  busy: boolean;
  autoFocus?: boolean;
  onSend: (text: string) => Promise<boolean>;
  onCancel?: () => void;
}) {
  const [text, setText] = useState("");
  const send = async () => {
    if (text.trim() && !busy && (await onSend(text.trim()))) setText("");
  };
  return (
    <div>
      <textarea
        rows={text.includes("\n") ? 5 : 2}
        autoFocus={autoFocus}
        value={text}
        aria-label={label}
        placeholder={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void send();
          else if (e.key === "Escape" && onCancel) onCancel();
          else return;
          e.preventDefault();
          e.stopPropagation();
        }}
        className={`${FIELD} resize-y`}
      />
      {(text || onCancel) && (
        <div className="mt-1.5 flex justify-end gap-1.5">
          {onCancel && (
            <button type="button" onClick={onCancel} className={QUIET}>
              Cancel
            </button>
          )}
          <button type="button" disabled={!text.trim() || busy} onClick={() => void send()} className={`${PRIMARY} !h-7 !px-2.5 !text-[12px] touch:!h-11`}>
            {busy && <Loader2 className="h-3 w-3 animate-spin" />}
            {button}
          </button>
        </div>
      )}
    </div>
  );
}

export function SectionTitle({ children, aside }: { children: ReactNode; aside?: ReactNode }) {
  return (
    <div className="mb-1.5 flex min-h-6 items-center gap-2">
      <h3 className="text-[12px] font-semibold text-[var(--fg)]">{children}</h3>
      {aside && <div className="ml-auto flex items-center gap-1 text-[11.5px] text-[var(--fg-muted)]">{aside}</div>}
    </div>
  );
}
