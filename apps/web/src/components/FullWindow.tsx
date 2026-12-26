import { useEffect, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useModalDialog } from "../hooks/useModalDialog";

const UNCOVER = "nb-uncover";
/** Closes what lies over the app, for something that happens in the app itself. */
export const uncover = () => window.dispatchEvent(new Event(UNCOVER));

/**
 * Gives a view the whole window. With `framed` it lies over the app, whose edge stays in sight, and a click there closes it.
 * Escape goes back, unless something inside has a use for it.
 */
export function FullWindow({ label, onClose, framed = false, children }: { label: string; onClose: () => void; framed?: boolean; children: ReactNode }) {
  const dialog = useModalDialog({ onClose, escapeLast: true });
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!framed) return;
    const onUncover = () => close.current();
    window.addEventListener(UNCOVER, onUncover);
    return () => window.removeEventListener(UNCOVER, onUncover);
  }, [framed]);
  const view = (
    <div
      ref={dialog}
      role="dialog"
      aria-modal="true"
      aria-label={label}
      tabIndex={-1}
      className={
        framed
          ? "nb-pop flex h-full w-full max-w-[1680px] flex-col overflow-hidden bg-[var(--bg)] shadow-2xl focus:outline-none sm:rounded-[18px] sm:border sm:border-[var(--border-strong)]"
          : "nb-safe-area fixed inset-0 z-[45] flex flex-col bg-[var(--bg)] focus:outline-none"
      }
    >
      {children}
    </div>
  );
  return createPortal(
    framed ? (
      <div data-covers-app="true" className="nb-overlay flex justify-center sm:p-5" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
        {view}
      </div>
    ) : (
      view
    ),
    document.body,
  );
}
