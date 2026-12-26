import { memo, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, Check, ChevronDown, ChevronRight, CornerDownLeft, Loader2, MessageSquarePlus, Sparkles, X } from "lucide-react";
import { shortMessage } from "../composer/message";
import { formatModelLabel } from "../modelLabels";
import { CopyButton } from "./CopyButton";
import { AnswerDraft, MarkdownView } from "./MarkdownView";
import { Tooltip } from "./Tooltip";

export interface BtwSideItem {
  id: string;
  question: string;
  status: "running" | "done" | "error";
  answer: string;
  model?: string;
  startedAt: number;
  finishedAt?: number;
  error?: string;
}

export interface BtwSideCardProps {
  items: BtwSideItem[];
  onDismiss: (id: string) => void;
  onDismissAll?: () => void;
  onInsertToComposer?: (text: string) => void;
  className?: string;
}

const MAX_VISIBLE_CARDS = 3;

function formatElapsed(ms: number, running: boolean): string {
  const safe = Math.max(0, ms);
  if (safe < 1000) return running ? "<1s" : `${(safe / 1000).toFixed(1)}s`;
  const totalSecs = safe / 1000;
  if (totalSecs < 60) {
    return running || totalSecs >= 10
      ? `${Math.floor(totalSecs)}s`
      : `${totalSecs.toFixed(1)}s`;
  }
  const mins = Math.floor(totalSecs / 60);
  const secs = Math.floor(totalSecs % 60);
  return `${mins}m ${secs.toString().padStart(2, "0")}s`;
}

function formatBtwInsertion(item: BtwSideItem): string {
  const answer = item.answer.trim();
  if (!answer) return "";
  const q = shortMessage(item.question, 200);
  return q ? `> /btw ${q}\n\n${answer}` : answer;
}

const ICON_BUTTON =
  "inline-flex h-6 w-6 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:w-11";

const BtwCardRow = memo(function BtwCardRow({
  item,
  onDismiss,
  onInsertToComposer,
}: {
  item: BtwSideItem;
  onDismiss: (id: string) => void;
  onInsertToComposer?: (text: string) => void;
}) {
  const [collapsed, setCollapsed] = useState(false);
  const [inserted, setInserted] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const insertTimerRef = useRef(0);

  useEffect(() => {
    if (item.status !== "running") return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [item.status]);

  useEffect(() => () => window.clearTimeout(insertTimerRef.current), []);

  const answer = item.answer.trim();
  const title = shortMessage(item.question, 200);
  const elapsedMs = (item.status === "running" ? now : (item.finishedAt ?? now)) - item.startedAt;

  const handleInsert = () => {
    onInsertToComposer?.(formatBtwInsertion(item));
    setInserted(true);
    window.clearTimeout(insertTimerRef.current);
    insertTimerRef.current = window.setTimeout(() => setInserted(false), 1400);
  };

  const isRunning = item.status === "running";
  const isError = item.status === "error";

  const borderToneClass = isError
    ? "border-[var(--danger)]/40"
    : isRunning
      ? "border-[var(--status-input)]/40"
      : "border-[var(--border-strong)]";

  return (
    <article
      data-btw-card={item.id}
      data-btw-status={item.status}
      onKeyDown={(e) => {
        if (e.key === "Escape" && !collapsed) {
          e.stopPropagation();
          setCollapsed(true);
        }
      }}
      className={`nb-reveal nb-glass-popover overflow-hidden rounded-[18px] border bg-[var(--surface-elevated)]/92 backdrop-blur-xl transition-colors ${borderToneClass}`}
    >
      {/* Header */}
      <div
        className={`flex items-center gap-2 bg-[var(--surface)]/60 px-3 py-2 ${
          collapsed ? "" : "border-b border-[var(--border)]"
        }`}
      >
        <button
          type="button"
          aria-expanded={!collapsed}
          aria-label={`Side question: ${title}`}
          onClick={() => setCollapsed((c) => !c)}
          className="group flex min-w-0 flex-1 items-center gap-2 text-left touch:min-h-11"
        >
          <span className="shrink-0 text-[var(--fg-subtle)] transition-colors group-hover:text-[var(--fg)]">
            {collapsed ? (
              <ChevronRight className="size-3.5" />
            ) : (
              <ChevronDown className="size-3.5" />
            )}
          </span>
          <span
            className={`inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 tabular-nums text-[10px] font-semibold tracking-tight ${
              isError
                ? "border-[var(--danger)]/35 bg-[var(--danger)]/14 text-[var(--danger)]"
                : "border-[var(--status-input)]/40 bg-[var(--status-input-soft)] text-[var(--status-input)]"
            }`}
          >
            {isError ? (
              <AlertCircle className="size-2.5 shrink-0" />
            ) : isRunning ? (
              <Sparkles className="size-2.5 shrink-0 motion-safe:animate-pulse" />
            ) : (
              <MessageSquarePlus className="size-2.5 shrink-0" />
            )}
            <span>/btw</span>
          </span>
          <span
            title={title}
            className="min-w-0 flex-1 truncate text-[12px] font-medium text-[var(--fg)]"
          >
            {title}
          </span>
        </button>

        {/* Telemetry + Actions */}
        <div className="flex shrink-0 items-center gap-1">
          <span role="status" className="sr-only">
            {isRunning ? "Answering" : isError ? "Failed" : "Answered"}
          </span>
          <span
            className={`inline-flex items-center gap-1 text-[10px] tabular-nums ${
              isError
                ? "text-[var(--danger)]"
                : isRunning
                  ? "text-[var(--status-input)]"
                  : "text-[var(--fg-subtle)]"
            }`}
          >
            {isRunning && <Loader2 className="size-3 shrink-0 motion-safe:animate-spin" />}
            <span>{formatElapsed(elapsedMs, isRunning)}</span>
          </span>

          {item.model && (
            <span
              title={item.model}
              className="hidden max-w-[132px] truncate rounded-full border border-[var(--border)] bg-[var(--surface)]/80 px-1.5 py-0.5 tabular-nums text-[10px] text-[var(--fg-subtle)] sm:inline-block"
            >
              {formatModelLabel(item.model)}
            </span>
          )}

          {(answer || item.error) && (
            <CopyButton text={answer || item.error!} title="Copy answer" iconOnly className={ICON_BUTTON} />
          )}

          {onInsertToComposer && answer && (
            <Tooltip
              label={inserted ? "Added to your message" : "Add to your message"}
              hint="Puts the question and its answer in the message box"
              tone={inserted ? "success" : "accent"}
              side="top"
            >
              <button
                type="button"
                data-btw-insert={item.id}
                aria-label="Add this answer to your message"
                onClick={handleInsert}
                className="inline-flex h-6 items-center gap-1 rounded-lg border border-transparent px-1.5 text-[10.5px] font-medium text-[var(--fg-muted)] transition hover:border-[var(--border)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:min-w-11 touch:justify-center"
              >
                {inserted ? (
                  <Check className="size-3 text-[var(--success)]" />
                ) : (
                  <CornerDownLeft className="size-3 text-[var(--accent)]" />
                )}
                <span className="hidden sm:inline">{inserted ? "Added" : "Add"}</span>
              </button>
            </Tooltip>
          )}

          <Tooltip label="Dismiss" side="top">
            <button
              type="button"
              data-btw-dismiss={item.id}
              aria-label={`Dismiss side question: ${title}`}
              onClick={() => onDismiss(item.id)}
              className={ICON_BUTTON}
            >
              <X className="size-3.5" />
            </button>
          </Tooltip>
        </div>
      </div>

      {/* Collapsible Scrollable Body */}
      <div className="nb-collapse" data-open={!collapsed ? "true" : "false"} inert={collapsed}>
        <div className="nb-collapse-inner">
          <div tabIndex={0} role="region" aria-label="Side answer" className="max-h-60 overflow-y-auto px-3.5 py-2.5 text-[13px] leading-[1.55] text-[var(--fg)]">
            {isError ? (
              <div className="space-y-1.5">
                <div className="flex items-start gap-2 text-[12.5px] text-[var(--danger)]">
                  <AlertCircle className="mt-0.5 size-3.5 shrink-0" />
                  <span className="break-words">{item.error || "Side question failed."}</span>
                </div>
                {answer && <MarkdownView content={answer} />}
              </div>
            ) : answer ? (
              <div className="[&>div]:text-[13px] [&>div]:leading-[1.58]">
                {/* The next message goes to the main conversation, whose agent hasn't seen this. */}
                <AnswerDraft.Provider value={null}>
                  <MarkdownView content={answer} live={isRunning} />
                </AnswerDraft.Provider>
              </div>
            ) : (
              <p className="text-[12px] text-[var(--fg-muted)]">
                {isRunning ? "Answering. The main conversation carries on meanwhile…" : "The model sent an empty answer."}
              </p>
            )}
          </div>
        </div>
      </div>
    </article>
  );
});

export const BtwSideCard = memo(function BtwSideCard({
  items,
  onDismiss,
  onDismissAll,
  onInsertToComposer,
  className,
}: BtwSideCardProps) {
  const { visibleItems, hiddenCount } = useMemo(() => {
    if (items.length <= MAX_VISIBLE_CARDS) {
      return { visibleItems: items, hiddenCount: 0 };
    }
    const indexed = items.map((item, index) => ({ item, index }));
    const prioritized = [...indexed].sort((a, b) => {
      const aRun = a.item.status === "running" ? 1 : 0;
      const bRun = b.item.status === "running" ? 1 : 0;
      if (aRun !== bRun) return bRun - aRun;
      if (a.item.startedAt !== b.item.startedAt) return b.item.startedAt - a.item.startedAt;
      return b.index - a.index;
    });
    const chosen = prioritized
      .slice(0, MAX_VISIBLE_CARDS)
      .sort((a, b) => a.index - b.index)
      .map((entry) => entry.item);
    return {
      visibleItems: chosen,
      hiddenCount: items.length - chosen.length,
    };
  }, [items]);

  if (items.length === 0) return null;

  const handleDismissAll = () => {
    if (onDismissAll) {
      onDismissAll();
      return;
    }
    for (const item of items) {
      onDismiss(item.id);
    }
  };

  return (
    <section
      role="region"
      aria-label="Side questions"
      data-btw-stack="true"
      className={`space-y-1.5 ${className ?? ""}`}
    >
      {(hiddenCount > 0 || items.length > 1) && (
        <div className="flex items-center justify-between px-1 text-[10.5px] text-[var(--fg-subtle)]">
          <span className="inline-flex items-center gap-1.5 tabular-nums">
            <Sparkles className="size-3 text-[var(--status-input)]" />
            <span>
              {hiddenCount > 0
                ? `Showing ${visibleItems.length} of ${items.length} side questions`
                : `${items.length} side questions`}
            </span>
          </span>
          <button
            type="button"
            data-btw-dismiss-all="true"
            onClick={handleDismissAll}
            className="rounded-md px-1.5 py-0.5 tabular-nums text-[10px] text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:px-3"
          >
            Dismiss all
          </button>
        </div>
      )}

      {visibleItems.map((item) => (
        <BtwCardRow
          key={item.id}
          item={item}
          onDismiss={onDismiss}
          onInsertToComposer={onInsertToComposer}
        />
      ))}
    </section>
  );
});
