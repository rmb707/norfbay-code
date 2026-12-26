import { X } from "lucide-react";
import type { ReactNode } from "react";
import { cancelInnermost, useModalDialog } from "../hooks/useModalDialog";
import { Tooltip } from "./Tooltip";

export function Modal({
  title,
  onClose,
  wide = false,
  children,
}: {
  title: string;
  onClose: () => void;
  wide?: boolean;
  children: ReactNode;
}) {
  const dialogRef = useModalDialog({ onClose: () => cancelInnermost(dialogRef.current) || onClose() });
  return (
    <div
      className="nb-overlay flex items-center justify-center p-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        className={`nb-pop flex max-h-full w-full flex-col rounded-[22px] border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] shadow-2xl focus:outline-none ${
          wide ? "max-w-2xl" : "max-w-md"
        }`}
      >
        <div className="flex shrink-0 items-center justify-between px-5 pt-5 pb-3.5">
          <h2 className="text-[15px] font-semibold tracking-[-0.02em] text-[var(--fg)]">{title}</h2>
          <Tooltip label="Close" shortcut="Esc" side="bottom">
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg p-1 text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95"
            >
              <X className="h-4 w-4" />
            </button>
          </Tooltip>
        </div>
        <div className="min-h-0 overflow-y-auto px-5 pb-5">{children}</div>
      </div>
    </div>
  );
}
