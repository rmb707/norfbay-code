import {
  cloneElement,
  isValidElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactElement,
} from "react";
import { createPortal } from "react-dom";
import { keysHere } from "../shortcuts";
import { pageScale } from "../utils/pageScale";

export type TooltipTone = "default" | "accent" | "success" | "warning" | "danger";
export type TooltipSide = "top" | "bottom" | "right" | "left";

// Shared warm-group timestamp: moving between neighboring toolbar/sidebar icons
// opens the next tooltip instantaneously (0ms) instead of making the user wait.
let lastTooltipClosedAt = 0;

interface TooltipChildProps {
  onPointerEnter?: (e: React.PointerEvent) => void;
  onPointerLeave?: (e: React.PointerEvent) => void;
  onFocus?: (e: React.FocusEvent) => void;
  onBlur?: (e: React.FocusEvent) => void;
  onMouseDown?: (e: React.MouseEvent) => void;
  title?: string;
  "aria-label"?: string;
}

export function Tooltip({
  label,
  hint,
  shortcut,
  tone = "default",
  side = "top",
  delay = 120,
  disabled = false,
  preserveTitle = false,
  children,
}: {
  label: string;
  hint?: string;
  shortcut?: string;
  tone?: TooltipTone;
  side?: TooltipSide;
  delay?: number;
  disabled?: boolean;
  preserveTitle?: boolean;
  children: ReactElement<TooltipChildProps>;
}) {
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number; resolvedSide: TooltipSide } | null>(null);
  const triggerElRef = useRef<HTMLElement | null>(null);
  const tipRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const pointerDownRef = useRef(false);

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  const show = useCallback(
    (el: HTMLElement | null) => {
      if (disabled || !label) return;
      triggerElRef.current = el;
      clearTimer();
      const warm = Date.now() - lastTooltipClosedAt < 480;
      if (warm || delay <= 0) {
        setOpen(true);
      } else {
        timerRef.current = window.setTimeout(() => {
          timerRef.current = null;
          setOpen(true);
        }, delay);
      }
    },
    [disabled, label, delay, clearTimer],
  );

  const hide = useCallback(() => {
    clearTimer();
    setOpen((wasOpen) => {
      if (wasOpen) lastTooltipClosedAt = Date.now();
      return false;
    });
  }, [clearTimer]);

  useEffect(() => () => clearTimer(), [clearTimer]);

  useEffect(() => {
    if (disabled) hide();
  }, [disabled, hide]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };
    const onScroll = () => hide();
    const onCloseAll = () => hide();
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("blur", onCloseAll);
    window.addEventListener("nb-close-popovers", onCloseAll);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("blur", onCloseAll);
      window.removeEventListener("nb-close-popovers", onCloseAll);
    };
  }, [open, hide]);

  useLayoutEffect(() => {
    if (!open || !triggerElRef.current) {
      setCoords(null);
      return;
    }
    const scale = pageScale();
    const rect = triggerElRef.current.getBoundingClientRect();
    const r = new DOMRect(rect.x / scale, rect.y / scale, rect.width / scale, rect.height / scale);
    const windowW = window.innerWidth / scale;
    const windowH = window.innerHeight / scale;
    const tip = tipRef.current;
    const tipW = tip ? tip.offsetWidth : Math.min(260, Math.max(88, label.length * 7 + (shortcut ? 36 : 20)));
    const tipH = tip ? tip.offsetHeight : hint ? 44 : 28;
    const gap = 7;
    const pad = 8;

    let resolvedSide: TooltipSide = side;
    if (side === "top" && r.top - tipH - gap < pad) resolvedSide = "bottom";
    else if (side === "bottom" && r.bottom + tipH + gap > windowH - pad) resolvedSide = "top";
    else if (side === "right" && r.right + tipW + gap > windowW - pad) resolvedSide = "left";
    else if (side === "left" && r.left - tipW - gap < pad) resolvedSide = "right";

    let top = 0;
    let left = 0;
    if (resolvedSide === "top") {
      top = r.top - tipH - gap;
      left = r.left + r.width / 2 - tipW / 2;
    } else if (resolvedSide === "bottom") {
      top = r.bottom + gap;
      left = r.left + r.width / 2 - tipW / 2;
    } else if (resolvedSide === "right") {
      top = r.top + r.height / 2 - tipH / 2;
      left = r.right + gap;
    } else {
      top = r.top + r.height / 2 - tipH / 2;
      left = r.left - tipW - gap;
    }

    left = Math.max(pad, Math.min(windowW - tipW - pad, left));
    top = Math.max(pad, Math.min(windowH - tipH - pad, top));
    setCoords({ top, left, resolvedSide });
  }, [open, label, hint, shortcut, side]);

  if (!isValidElement(children)) return children;

  const toneDot =
    tone === "warning"
      ? "bg-[var(--warning)]"
      : tone === "danger"
        ? "bg-[var(--danger)]"
        : tone === "success"
          ? "bg-[var(--success)]"
          : tone === "accent"
            ? "bg-[var(--accent)]"
            : null;

  const toneBorder =
    tone === "warning"
      ? "border-[var(--warning)]/35"
      : tone === "danger"
        ? "border-[var(--danger)]/35"
        : tone === "success"
          ? "border-[var(--success)]/35"
          : tone === "accent"
            ? "border-[var(--accent)]/35"
            : "border-[var(--border-strong)]";

  const childProps = children.props;
  const trigger = cloneElement(children, {
    title: preserveTitle ? childProps.title : undefined,
    "aria-label": childProps["aria-label"] ?? label,
    // React keeps mouse events from a disabled button, and those need the label most.
    onPointerEnter: (e: React.PointerEvent) => {
      childProps.onPointerEnter?.(e);
      if (e.pointerType !== "touch") show(e.currentTarget as HTMLElement);
    },
    onPointerLeave: (e: React.PointerEvent) => {
      childProps.onPointerLeave?.(e);
      hide();
    },
    onFocus: (e: React.FocusEvent) => {
      childProps.onFocus?.(e);
      if (pointerDownRef.current) {
        pointerDownRef.current = false;
        return;
      }
      // Show tooltip on keyboard focus only, not after mouse click / popover focus restore
      const el = e.currentTarget as HTMLElement;
      if (el.matches?.(":focus-visible")) {
        show(el);
      }
    },
    onBlur: (e: React.FocusEvent) => {
      childProps.onBlur?.(e);
      hide();
    },
    onMouseDown: (e: React.MouseEvent) => {
      pointerDownRef.current = true;
      childProps.onMouseDown?.(e);
      hide();
    },
  });

  return (
    <>
      {trigger}
      {open && !disabled &&
        createPortal(
          <div
            ref={tipRef}
            role="tooltip"
            data-nb-tooltip="true"
            data-tooltip-tone={tone}
            style={{
              top: coords ? `${coords.top}px` : "-9999px",
              left: coords ? `${coords.left}px` : "-9999px",
              boxShadow: "var(--shadow-popover)",
              visibility: coords ? "visible" : "hidden",
            }}
            className={`pointer-events-none fixed z-[100] max-w-[260px] rounded-lg border ${toneBorder} bg-[var(--surface-elevated)]/96 px-2.5 py-1.5 text-[11px] leading-tight text-[var(--fg)] backdrop-blur-md motion-safe:animate-[nb-tip-in_120ms_cubic-bezier(0.23,1,0.32,1)]`}
          >
            <div className="flex items-center gap-1.5 whitespace-nowrap font-medium">
              {toneDot && <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${toneDot}`} />}
              <span>{label}</span>
              {shortcut && keysHere(shortcut) && (
                <kbd className="ml-1 rounded bg-[var(--surface-active)] px-1 py-0.5 tabular-nums text-[10px] font-normal text-[var(--fg-muted)]">
                  {keysHere(shortcut)}
                </kbd>
              )}
            </div>
            {hint && (
              <div className="mt-0.5 text-[10px] font-normal text-[var(--fg-muted)]">
                {keysHere(hint)}
              </div>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
