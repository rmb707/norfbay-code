import { useEffect, useState } from "react";
import { Bot, ChevronDown, Globe, MessageSquare } from "lucide-react";
import { api, errorText } from "../api";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import { browserProfileName, formatModelLabel, projectName } from "../modelLabels";
import { liveActivity, waitingWords } from "../threadStatus";
import type { LiveActivityItem, ThreadTreeNode } from "../types";

function fmtElapsed(seconds: number) {
  const total = Math.max(0, Math.floor(seconds));
  if (total < 60) return `${total}s`;
  const minutes = Math.floor(total / 60);
  if (minutes < 60) return `${minutes}m`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function itemTitle(item: LiveActivityItem) {
  return item.kind === "browser" ? "Browser" : item.title;
}

function ItemIcon({ kind }: { kind: LiveActivityItem["kind"] }) {
  const Icon = kind === "subagent" ? Bot : kind === "thread" ? MessageSquare : Globe;
  return <Icon size={14} strokeWidth={1.8} aria-hidden="true" />;
}

const KINDS = [
  { of: "threads", kind: "thread", one: "running thread", many: "running threads" },
  { of: "agents", kind: "subagent", one: "subagent", many: "subagents" },
  { of: "browsers", kind: "browser", one: "open browser", many: "open browsers" },
] as const;

export function LiveActivityPill({
  running,
  inline = false,
  dotOnly,
  hasHintActive,
  onJumpToThread,
  onJumpToLane,
  onOpenBrowser,
  onNotify,
}: {
  running: ThreadTreeNode[];
  inline?: boolean;
  /** Show a coloured dot and the counts, for headers without room for words. */
  dotOnly: boolean;
  hasHintActive?: boolean;
  onJumpToThread: (projectId: string, threadId: string) => void;
  onJumpToLane: (projectId: string, laneId: string) => void;
  onOpenBrowser: () => void;
  onNotify: (msg: string) => void;
}) {
  const [items, setItems] = useState<LiveActivityItem[]>([]);
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [stopping, setStopping] = useState<string | null>(null);

  useEffect(() => {
    let mounted = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const refresh = async () => {
      if (document.hidden) {
        timer = setTimeout(refresh, 4000);
        return;
      }
      try {
        const payload = await api.activityLive();
        if (!mounted) return;
        setItems(payload.items ?? []);
        timer = setTimeout(refresh, (payload.items?.length ?? 0) > 0 || hasHintActive ? 4000 : 12000);
      } catch {
        if (mounted) timer = setTimeout(refresh, hasHintActive ? 4000 : 12000);
      }
    };
    refresh();
    return () => {
      mounted = false;
      if (timer) clearTimeout(timer);
    };
  }, [hasHintActive]);

  const activity = liveActivity(running, items);
  const { shown } = activity;
  const counts = KINDS.map((kind) => ({ ...kind, count: activity[kind.of] })).filter(({ count }) => count > 0);
  if (counts.length === 0 && shown.length === 0) return null;

  const waiting = activity.waiting.length;
  const hasWaiting = waiting > 0;
  const waitingInput = activity.waiting.filter((item) => item.status === "input").length;
  const waitingApproval = waiting - waitingInput;
  const words = [...counts.map(({ count, one, many }) => `${count} ${count === 1 ? one : many}`), hasWaiting && `${waiting} waiting for you`].filter(Boolean).join(", ");
  const dotColor =
    waitingApproval > 0
      ? "bg-[var(--warning)]"
      : waitingInput > 0
        ? "bg-[var(--status-input)]"
        : "bg-[var(--accent)]";
  const waitTextColor = waitingApproval > 0 ? "text-[var(--warning)]" : "text-[var(--status-input)]";
  const waitingShown = !dotOnly && shown.length === 1 ? "" : waitingWords(waiting, counts.length > 0, dotOnly);
  const refresh = async () => {
    try {
      const payload = await api.activityLive();
      setItems(payload.items ?? []);
    } catch {
      // The daemon may briefly restart. The next poll will recover.
    }
  };
  const stop = async (item: LiveActivityItem) => {
    if (stopping) return;
    if (item.kind === "subagent" && !item.project_id) return;
    setStopping(item.id);
    try {
      if (item.kind === "subagent" && item.project_id) await api.cancelLane(item.project_id, item.id);
      else if (item.kind === "browser") await api.browserClose(item.id);
      onNotify(`${itemTitle(item)} stopped`);
      await refresh();
    } catch (err) {
      onNotify(`Could not stop it: ${errorText(err)}`);
    } finally {
      setStopping(null);
    }
  };

  return (
    <div ref={wrapRef} className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        data-live-activity-pill="true"
        aria-expanded={open}
        aria-label={words}
        title={open ? undefined : words}
        onClick={() => setOpen((value) => !value)}
        className="nb-tool-btn px-2.5 transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
      >
        <span className={`h-1.5 w-1.5 shrink-0 animate-pulse rounded-full ${dotColor}`} />
        {inline ? <span className="min-w-0 whitespace-normal text-left">{words}</span> : !dotOnly && shown.length === 1 ? (
          <span className="max-w-[160px] truncate">{itemTitle(shown[0])}</span>
        ) : (
          counts.map(({ kind, count }) => (
            <span key={kind} data-live-count={kind} className="inline-flex shrink-0 items-center gap-1 tabular-nums">
              {kind !== "thread" && <ItemIcon kind={kind} />}
              {count}
              {kind === "thread" && !dotOnly && " running"}
            </span>
          ))
        )}
        {!inline && waitingShown && <span data-live-waiting="true" className={`shrink-0 tabular-nums ${waitTextColor}`}>{waitingShown}</span>}
        <ChevronDown size={13} className={`shrink-0 transition-transform ${open ? "rotate-180" : ""}`} aria-hidden="true" />
      </button>

      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            if (!inline) keepOnScreen(el);
          }}
          className="nb-pop absolute right-0 top-9 z-40 w-[360px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] shadow-[var(--shadow-popover)]"
        >
          <div className="flex items-center justify-between gap-3 border-b border-[var(--border)] px-4 py-3">
            <span className="text-sm font-medium text-[var(--fg)]">Live activity</span>
            <span data-live-breakdown="true" className="text-[11px] tabular-nums text-[var(--fg-subtle)]">{words}</span>
          </div>
          <div className="max-h-[360px] overflow-y-auto divide-y divide-[var(--border)]">
            {shown.slice(0, 60).map((item) => {
              const canStop = item.kind === "browser" || (item.kind === "subagent" && !!item.project_id);
              return (
                <div key={`${item.kind}-${item.id}`} className="px-4 py-3">
                  <div className="flex gap-2.5">
                    <span className="mt-0.5 text-[var(--fg-muted)]"><ItemIcon kind={item.kind} /></span>
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="truncate text-sm text-[var(--fg)]">{itemTitle(item)}</span>
                        <span className="max-w-[120px] truncate rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)]">{projectName(item.project_title)}</span>
                      </div>
                      <div className="mt-1 truncate text-xs text-[var(--fg-muted)]">{item.detail}</div>
                      <div className="mt-1 text-[11px] tabular-nums text-[var(--fg-subtle)]">{item.kind === "browser" ? browserProfileName(item.title) : formatModelLabel(item.model)} · {fmtElapsed(item.elapsed_secs)}</div>
                      <div className="mt-2 flex gap-2">
                        <button type="button" className="rounded-md px-2 py-1 text-xs text-[var(--accent)] hover:bg-[var(--surface-hover)]" onClick={() => { if (item.kind === "browser") onOpenBrowser(); else if (item.project_id && item.kind === "subagent") onJumpToLane(item.project_id, item.id); else if (item.project_id) onJumpToThread(item.project_id, item.id); setOpen(false); }}>Open</button>
                        {canStop && <button type="button" disabled={stopping === item.id} className="rounded-md px-2 py-1 text-xs text-[var(--danger)] hover:bg-[var(--surface-hover)] disabled:opacity-50" onClick={() => stop(item)}>{stopping === item.id ? "Stopping…" : "Stop"}</button>}
                      </div>
                    </div>
                  </div>
                </div>
              );
            })}
            {shown.length > 60 && (
              <div className="px-4 py-2.5 text-center text-[11px] tabular-nums text-[var(--fg-subtle)]">
                +{(shown.length - 60).toLocaleString()} more active
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
