import { useEffect, useLayoutEffect, useRef, type MouseEvent as ReactMouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Check, type LucideIcon } from "lucide-react";
import { closeOnBack } from "../backButton";
import { keysHere } from "../shortcuts";
import { pageScale } from "../utils/pageScale";

/** What a menu opens next to: a button, by default ending where it ends, or the point that was right-clicked, in `row`. */
export type MenuAnchor = { button: HTMLElement; align?: "left" } | { x: number; y: number; row?: HTMLElement | null };

export function anchorAtPointer(e: ReactMouseEvent): MenuAnchor {
  const box = e.currentTarget.getBoundingClientRect();
  const row = e.currentTarget.querySelector<HTMLElement>("[data-nav-row]");
  // Opened from the keyboard there is no pointer, so sit under the row.
  return e.clientX || e.clientY ? { x: e.clientX, y: e.clientY, row } : { x: box.left + 24, y: box.bottom, row };
}

/**
 * A menu that always fits the window: arrows walk it, Escape or a click elsewhere closes it, choosing an item closes it.
 * As a `dialog` it holds other controls, and Tab moves between them.
 */
export function RowMenu({
  anchor,
  label,
  role = "menu",
  className = "w-56",
  onClose,
  children,
  ...data
}: {
  anchor: MenuAnchor;
  label: string;
  role?: "menu" | "dialog";
  className?: string;
  onClose: () => void;
  children: ReactNode;
  [data: `data-${string}`]: string | undefined;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useLayoutEffect(() => {
    const el = ref.current!;
    const gap = 8;
    // Rectangles and pointer positions are in screen pixels, `left` and `top` in pixels of the app's own zoom.
    const zoom = pageScale();
    const [width, height] = [window.innerWidth / zoom, window.innerHeight / zoom];
    const box = "button" in anchor ? anchor.button.getBoundingClientRect() : { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y };
    const left = "button" in anchor && !anchor.align ? box.right / zoom - el.offsetWidth : box.left / zoom;
    const below = box.bottom / zoom + 4;
    const top = below + el.offsetHeight + gap <= height ? below : box.top / zoom - 4 - el.offsetHeight;
    el.style.left = `${Math.max(gap, Math.min(left, width - el.offsetWidth - gap))}px`;
    el.style.top = `${Math.max(gap, Math.min(top, height - el.offsetHeight - gap))}px`;
  }, [anchor]);

  useEffect(() => {
    const el = ref.current!;
    const button = "button" in anchor ? anchor.button : null;
    // The focus can be in another row than the one that was right-clicked.
    opener.current = button ?? ("row" in anchor ? anchor.row : null) ?? (document.activeElement as HTMLElement | null);
    const items = () => Array.from(el.querySelectorAll<HTMLElement>("button:not([disabled])"));
    items()[0]?.focus({ preventScroll: true });

    const dismiss = () => close.current();
    const closed = closeOnBack(dismiss);
    // The button that opened the menu closes it by itself. Wheel rather than scroll: a streaming thread scrolls all the time.
    const onOutside = (e: Event) => {
      if (!el.contains(e.target as Node) && !button?.contains(e.target as Node)) dismiss();
    };
    const onKey = (e: KeyboardEvent) => {
      const all = items();
      const at = all.indexOf(document.activeElement as HTMLElement);
      const next =
        e.key === "ArrowDown" ? (at + 1) % all.length
        : e.key === "ArrowUp" ? (at - 1 + all.length) % all.length
        : e.key === "Home" ? 0
        : e.key === "End" ? all.length - 1
        : null;
      if (next !== null) all[next]?.focus();
      else if (e.key === "Escape" || (e.key === "Tab" && role === "menu")) {
        dismiss();
        opener.current?.focus({ preventScroll: true });
      } else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("pointerdown", onOutside, true);
    window.addEventListener("wheel", onOutside, true);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("resize", dismiss);
    window.addEventListener("nb-close-popovers", dismiss);
    return () => {
      window.removeEventListener("pointerdown", onOutside, true);
      window.removeEventListener("wheel", onOutside, true);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("nb-close-popovers", dismiss);
      closed();
    };
  }, []);

  return createPortal(
    <div
      ref={ref}
      role={role}
      aria-label={label}
      onClick={(e) => {
        e.stopPropagation();
        if (!(e.target as Element).closest("[role^=menuitem]")) return;
        // Before what was chosen opens and takes the focus itself.
        opener.current?.focus({ preventScroll: true });
        onClose();
      }}
      onContextMenu={(e) => e.preventDefault()}
      className={`nb-pop nb-glass-popover fixed z-[90] max-h-[calc(100dvh/var(--nb-zoom,1)-16px)] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-y-auto rounded-[14px] p-1 text-xs ${className}`}
      {...data}
    >
      {children}
    </div>,
    document.body,
  );
}

export function MenuItem({
  icon: Icon,
  hint,
  shortcut,
  count,
  disabled,
  checked,
  onSelect,
  children,
  ...data
}: {
  icon?: LucideIcon;
  hint?: string;
  shortcut?: string;
  /** How many there are behind this item; not shown for none. */
  count?: number;
  disabled?: boolean;
  /** Set for a choice among several. */
  checked?: boolean;
  onSelect: () => void;
  children: ReactNode;
  [data: `data-${string}`]: string | undefined;
}) {
  return (
    <button
      type="button"
      role={checked === undefined ? "menuitem" : "menuitemradio"}
      aria-checked={checked}
      disabled={disabled}
      onClick={onSelect}
      className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[var(--fg)] enabled:hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] focus-visible:outline-none disabled:opacity-50 touch:min-h-11"
      {...data}
    >
      {Icon && <Icon className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />}
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 items-center gap-2 truncate">{children}</span>
        {hint && <span className="block text-[10.5px] text-[var(--fg-subtle)]">{hint}</span>}
      </span>
      {!!count && <span className="shrink-0 text-[11px] tabular-nums text-[var(--fg-muted)]">{count}</span>}
      {shortcut && <kbd className="shrink-0 text-[11px] text-[var(--fg-subtle)] touch:hidden">{keysHere(shortcut)}</kbd>}
      {checked && <Check className="h-3 w-3 shrink-0 text-[var(--accent)]" />}
    </button>
  );
}

export function MenuDivider() {
  return <div role="separator" className="my-1 border-t border-[var(--border)]" />;
}
