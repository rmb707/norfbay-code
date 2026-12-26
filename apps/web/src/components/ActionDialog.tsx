import type { ReactNode } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { useModalDialog } from "../hooks/useModalDialog";

export const Code = ({ children }: { children: ReactNode }) => (
  <code className="[overflow-wrap:anywhere] font-mono text-[12px] text-[var(--fg)]">{children}</code>
);

/** A dialog that says what an action will do before it is done. Stays open while the action runs. */
export function ActionDialog({
  title,
  icon,
  busy,
  onClose,
  children,
  footer,
}: {
  title: string;
  icon: ReactNode;
  busy: boolean;
  onClose: () => void;
  children: ReactNode;
  footer: ReactNode;
}) {
  const close = () => !busy && onClose();
  const dialogRef = useModalDialog({ onClose: close });
  return createPortal(
    <div
      className="nb-overlay z-[90] flex items-center justify-center p-3"
      onMouseDown={(e) => e.target === e.currentTarget && close()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex max-h-full w-full max-w-[460px] flex-col overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] text-[12.5px] text-[var(--fg)] focus:outline-none"
      >
        <header className="flex items-center gap-2 border-b border-[var(--border)] px-4 py-3">
          {icon}
          <h2 className="min-w-0 flex-1 truncate text-[14px] font-semibold">{title}</h2>
          <button type="button" aria-label="Close" title="Close" disabled={busy} onClick={close} className="nb-tool-btn">
            <X className="h-4 w-4" />
          </button>
        </header>
        <div className="min-h-0 space-y-3 overflow-y-auto px-4 py-3 leading-relaxed">{children}</div>
        <footer className="flex justify-end gap-2 border-t border-[var(--border)] px-4 py-3">
          <button
            type="button"
            disabled={busy}
            onClick={close}
            className="h-8 rounded-lg px-3 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45"
          >
            Cancel
          </button>
          {footer}
        </footer>
      </div>
    </div>,
    document.body,
  );
}
