import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { WifiOff, X } from "lucide-react";
import { usePhone } from "../hooks/usePhone";

export interface Toast {
  id: number;
  message: string;
  tone: "default" | "accent" | "warning" | "danger" | "success";
  actionLabel?: string;
  onAction?: () => void;
}

/** A lost connection usually comes back at once, so only a longer one is worth a notice. */
const OFFLINE_NOTICE_MS = 2_500;

/** A click this soon after a notice took the place of another one under the mouse was meant for that one. */
const UNREAD_MS = 400;

const PILL =
  "nb-reveal nb-glass-popover pointer-events-auto flex max-w-[min(480px,100%)] items-center gap-2.5 rounded-[18px] border px-3.5 py-1.5 text-xs font-medium text-[var(--fg)]";
const ACTION =
  "shrink-0 rounded-full bg-[var(--accent)] px-2.5 py-0.5 text-[11px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110";
const OFFLINE = "Can’t reach NB Code. Trying again…";
const BORDER: Record<Toast["tone"], string> = {
  default: "border-[var(--border-strong)]",
  accent: "border-[var(--accent)]/40",
  warning: "border-[var(--warning)]/45",
  danger: "border-[var(--danger)]/45",
  success: "border-[var(--success)]/40",
};

/** Short messages at the top of the window, above dialogs so that their errors can be read too. */
export function Notices({
  toast,
  announcement,
  onDismiss,
  offline,
  onRetry,
}: {
  toast: Toast | null;
  /** Read out by screen readers. */
  announcement: string;
  onDismiss: () => void;
  offline: boolean;
  onRetry: () => void;
}) {
  const [showOffline, setShowOffline] = useState(false);
  useEffect(() => {
    if (!offline) return;
    const timer = window.setTimeout(() => setShowOffline(true), OFFLINE_NOTICE_MS);
    return () => {
      window.clearTimeout(timer);
      setShowOffline(false);
    };
  }, [offline]);

  // Fixed drawers and sheets need the same clearance as the thread itself.
  const phone = usePhone();
  const stack = useRef<HTMLDivElement>(null);
  const visible = !!toast || showOffline;
  useLayoutEffect(() => {
    const node = stack.current;
    if (!phone || !visible || !node) return;
    const root = document.documentElement;
    const measure = () => root.style.setProperty("--nb-notice-height", `${node.offsetHeight}px`);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => {
      observer.disconnect();
      root.style.removeProperty("--nb-notice-height");
    };
  }, [phone, visible]);

  const shown = useRef<{ id: number; replacedAt: number } | null>(null);
  const isOver = useRef(false);
  useLayoutEffect(() => {
    if (toast?.id === shown.current?.id) return;
    if (!toast) isOver.current = false;
    shown.current = toast && { id: toast.id, replacedAt: isOver.current ? performance.now() : -Infinity };
  }, [toast]);
  const isMeant = (e: MouseEvent) => !e.detail || performance.now() - (shown.current?.replacedAt ?? -Infinity) > UNREAD_MS;

  return (
    <div ref={stack} data-notices className="pointer-events-none fixed inset-x-0 top-[calc(env(safe-area-inset-top)+60px)] z-[200] flex flex-col items-center gap-2 px-3">
      <div role="status" className="sr-only">
        {showOffline ? OFFLINE : announcement}
      </div>
      {showOffline && (
        <div data-offline-notice="true" className={`${PILL} ${BORDER.warning}`}>
          <WifiOff className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
          <span>{OFFLINE}</span>
          <button type="button" onClick={onRetry} className={ACTION}>
            Try now
          </button>
        </div>
      )}
      {toast && (
        <div key={toast.id} data-hud-toast="true" onPointerEnter={() => (isOver.current = true)} onPointerLeave={() => (isOver.current = false)} className={`${PILL} ${BORDER[toast.tone]}`}>
          <span className="line-clamp-4 min-w-0 whitespace-pre-line [overflow-wrap:anywhere]">{toast.message}</span>
          {toast.actionLabel && toast.onAction && (
            <button
              type="button"
              data-toast-action-btn="true"
              onClick={(e) => {
                if (!isMeant(e)) return;
                onDismiss();
                toast.onAction?.();
              }}
              className={ACTION}
            >
              {toast.actionLabel}
            </button>
          )}
          <button
            type="button"
            aria-label="Dismiss"
            onClick={(e) => isMeant(e) && onDismiss()}
            className="shrink-0 rounded-full p-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
          >
            <X className="h-3 w-3" />
          </button>
        </div>
      )}
    </div>
  );
}
