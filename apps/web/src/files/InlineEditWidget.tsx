import { useMemo, useRef, useState, type KeyboardEvent } from "react";
import { AlertTriangle, Check, CornerDownLeft, RefreshCw, Sparkles, Square, X } from "lucide-react";
import { keysHere } from "../shortcuts";
import { computeInlineDiff } from "./inlineEdit";

interface InlineEditWidgetProps {
  startLine: number;
  endLine: number;
  original: string;
  prompt: string;
  onPromptChange: (value: string) => void;
  streaming: boolean;
  previewText: string | null;
  hasProposal: boolean;
  error: string | null;
  stale: boolean;
  onSubmit: (prompt: string) => void;
  onFollowUp: (instruction: string) => void;
  onStop: () => void;
  onAccept: () => void;
  onReject: () => void;
  onReload: () => void;
}

export function InlineEditWidget({
  startLine,
  endLine,
  original,
  prompt,
  onPromptChange,
  streaming,
  previewText,
  hasProposal,
  error,
  stale,
  onSubmit,
  onFollowUp,
  onStop,
  onAccept,
  onReject,
  onReload,
}: InlineEditWidgetProps) {
  const [followUp, setFollowUp] = useState("");
  const promptField = useRef<HTMLInputElement>(null);
  const rangeLabel = startLine === endLine ? `Line ${startLine}` : `Lines ${startLine}–${endLine}`;
  const showDiff = previewText !== null && (hasProposal || previewText.length > 0);
  const diffLines = useMemo(
    () => (showDiff && previewText !== null ? computeInlineDiff(original, previewText) : []),
    [showDiff, original, previewText],
  );
  const hasVisibleChange = useMemo(
    () => diffLines.some((line) => line.kind !== "ctx"),
    [diffLines],
  );

  const submitPrompt = () => {
    const trimmed = prompt.trim();
    if (!trimmed || streaming) return;
    onSubmit(trimmed);
  };

  const submitFollowUp = () => {
    const trimmed = followUp.trim();
    if (!trimmed || streaming || !hasProposal) return;
    setFollowUp("");
    // This field goes away while the model writes, and Escape has to work meanwhile.
    promptField.current?.focus();
    onFollowUp(trimmed);
  };

  const handleContainerKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape" && !e.nativeEvent.isComposing) {
      e.preventDefault();
      e.stopPropagation();
      onReject();
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && hasProposal && !streaming && !stale) {
      e.preventDefault();
      e.stopPropagation();
      onAccept();
      return;
    }
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      e.stopPropagation();
    }
  };

  return (
    <div
      data-inline-edit-widget="true"
      role="region"
      aria-label="Inline AI edit"
      onKeyDown={handleContainerKeyDown}
      className="mx-2 my-1.5 max-w-3xl whitespace-normal rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-2.5 font-sans text-[12px] leading-normal text-[var(--fg)] shadow-[var(--shadow-card)]"
    >
      <div className="mb-2 flex flex-wrap items-center gap-1.5">
        <span className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-[var(--fg)]">
          <Sparkles className="h-3.5 w-3.5 text-[var(--accent)]" />
          Edit with AI
        </span>
        <span className="rounded-md bg-[var(--surface)] px-1.5 py-0.5 text-[10.5px] tabular-nums text-[var(--fg-muted)]">
          {rangeLabel}
        </span>
        {streaming && (
          <span className="nb-pulse text-[11px] text-[var(--accent)]">Editing…</span>
        )}
        <button
          type="button"
          aria-label="Close inline edit"
          title="Close (Esc)"
          onClick={onReject}
          className="nb-tool-btn ml-auto"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>

      <div className="flex flex-wrap items-center gap-1.5">
        <input
          ref={promptField}
          type="text"
          data-inline-edit-prompt="true"
          autoFocus
          value={prompt}
          readOnly={streaming}
          aria-label="Describe how to edit the selected lines"
          placeholder="Describe how to change these lines…"
          onChange={(e) => onPromptChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              e.stopPropagation();
              submitPrompt();
            }
          }}
          className="h-8 min-w-0 flex-1 basis-48 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none read-only:opacity-60 touch:h-11"
        />
        {streaming ? (
          <button
            type="button"
            data-inline-edit-stop="true"
            onClick={onStop}
            className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] touch:h-11"
          >
            <Square className="h-3 w-3 fill-current" />
            Stop
          </button>
        ) : (
          <button
            type="button"
            data-inline-edit-submit="true"
            disabled={!prompt.trim() || stale}
            onClick={submitPrompt}
            className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 text-[11.5px] font-medium text-[var(--accent-fg)] touch:h-11"
          >
            <CornerDownLeft className="h-3 w-3" />
            {hasProposal ? "Regenerate" : "Edit"}
          </button>
        )}
      </div>

      {(error || stale) && (
        <div
          data-inline-edit-error="true"
          role="alert"
          className="mt-2 flex flex-wrap items-center gap-2 rounded-lg border border-[var(--danger)]/35 bg-[color-mix(in_srgb,var(--danger)_10%,transparent)] px-2.5 py-2 text-[11.5px] text-[var(--fg)]"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-[var(--danger)]" />
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
            {stale ? "These lines changed in the meantime." : error}
          </span>
          {stale && (
            <button
              type="button"
              data-inline-edit-reload="true"
              onClick={onReload}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] touch:h-11"
            >
              <RefreshCw className="h-3 w-3" />
              Start again
            </button>
          )}
        </div>
      )}

      {streaming && !showDiff && (
        <p className="mt-2 px-1 text-[11.5px] text-[var(--fg-muted)]">Waiting for changes…</p>
      )}

      {showDiff && (
        <div
          data-inline-edit-diff="true"
          className="mt-2 max-h-72 overflow-auto rounded-lg border border-[var(--border)] bg-[var(--code-bg)] font-mono text-[11.5px] leading-[1.55]"
        >
          {diffLines.length === 0 ? (
            <div className="px-2.5 py-2 font-sans text-[11.5px] text-[var(--fg-muted)]">Nothing is left of these lines.</div>
          ) : (
            diffLines.map((line, index) => {
              const lineBg =
                line.kind === "del"
                  ? "bg-[color-mix(in_srgb,var(--danger)_14%,transparent)] text-[var(--fg)]"
                  : line.kind === "add"
                    ? "bg-[color-mix(in_srgb,var(--success)_14%,transparent)] text-[var(--fg)]"
                    : "text-[var(--fg-muted)]";
              const signColor =
                line.kind === "del"
                  ? "text-[var(--danger)]"
                  : line.kind === "add"
                    ? "text-[var(--success)]"
                    : "text-[var(--fg-subtle)]";
              const sign = line.kind === "del" ? "-" : line.kind === "add" ? "+" : " ";
              const displayLine =
                line.kind === "del"
                  ? line.oldLine !== null
                    ? startLine - 1 + line.oldLine
                    : ""
                  : line.newLine !== null
                    ? startLine - 1 + line.newLine
                    : "";
              return (
                <div
                  key={`${index}-${line.kind}`}
                  data-inline-diff-kind={line.kind}
                  className={`flex items-baseline whitespace-pre px-2 py-[1px] ${lineBg}`}
                >
                  <span className="w-8 shrink-0 select-none pr-2 text-right text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                    {displayLine}
                  </span>
                  <span className={`w-4 shrink-0 select-none font-semibold ${signColor}`}>{sign}</span>
                  <span className="min-w-0 flex-1">{line.text || " "}</span>
                </div>
              );
            })
          )}
          {hasProposal && !streaming && !hasVisibleChange && (
            <div className="border-t border-[var(--border)] px-2.5 py-1 font-sans text-[11px] text-[var(--fg-subtle)]">
              No changes proposed.
            </div>
          )}
        </div>
      )}

      {hasProposal && !streaming && (
        <div className="mt-2 space-y-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <input
              type="text"
              data-inline-edit-followup-input="true"
              value={followUp}
              disabled={stale}
              aria-label="Ask for a follow-up adjustment"
              placeholder="Refine this change…"
              onChange={(e) => setFollowUp(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  e.stopPropagation();
                  submitFollowUp();
                }
              }}
              className="h-7 min-w-0 flex-1 basis-44 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[11.5px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-60 touch:h-11"
            />
            <button
              type="button"
              data-inline-edit-followup-submit="true"
              disabled={!followUp.trim() || stale}
              onClick={submitFollowUp}
              className="inline-flex h-7 shrink-0 items-center rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] disabled:opacity-40 touch:h-11"
            >
              Refine
            </button>
          </div>
          <div className="flex flex-wrap items-center justify-end gap-1.5">
            <button
              type="button"
              data-inline-edit-reject="true"
              onClick={onReject}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[11.5px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11"
            >
              Reject
              <kbd className="text-[10.5px] opacity-75">Esc</kbd>
            </button>
            <button
              type="button"
              data-inline-edit-accept="true"
              disabled={stale}
              onClick={onAccept}
              className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md bg-[var(--accent)] px-3 text-[11.5px] font-medium text-[var(--accent-fg)] touch:h-11"
            >
              <Check className="h-3 w-3" />
              Accept
              <kbd className="text-[10.5px] opacity-85">{keysHere("⌘↵")}</kbd>
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
