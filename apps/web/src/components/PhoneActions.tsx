import { Ellipsis, X } from "lucide-react";
import { useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { usePhone } from "../hooks/usePhone";
import { useModalDialog } from "../hooks/useModalDialog";

/** Keep one set of handlers. On phones the same controls open outside the scrolling message. */
export function PhoneActions(props: { title: string; children: ReactNode; onPrepare?: () => void }) {
  return usePhone() ? <ActionSheet {...props} /> : props.children;
}

function ActionSheet({ title, children, onPrepare }: Parameters<typeof PhoneActions>[0]) {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const ref = useModalDialog({ open, onClose: close });
  return (
    <>
      <button
        type="button"
        aria-label={title}
        aria-haspopup="dialog"
        aria-expanded={open}
        className="nb-tool-btn ml-auto"
        onPointerDown={onPrepare}
        onClick={() => setOpen(true)}
      >
        <Ellipsis className="size-4" />
      </button>
      {open && createPortal(
        <div className="nb-overlay flex items-end justify-center" onClick={(e) => { if (e.target === e.currentTarget) close(); }}>
          <div ref={ref} tabIndex={-1} role="dialog" aria-modal="true" aria-label={title}
            className="nb-phone-actions nb-glass-popover flex max-h-full w-full max-w-md flex-col rounded-t-2xl border border-[var(--border)] bg-[var(--surface-modal)] px-4 pb-3 text-[var(--fg)] outline-none">
            <div className="flex shrink-0 items-center justify-between border-b border-[var(--border)] py-1">
              <h2 className="font-semibold">{title}</h2>
              <button type="button" className="nb-tool-btn" onClick={close} aria-label="Close actions"><X className="size-4" /></button>
            </div>
            <div className="min-h-0 overflow-auto" onClick={(e) => {
              const button = (e.target as Element).closest("button");
              if (button && !button.matches("[aria-pressed], [data-voice-listen-btn], [data-voice-rate-btn], [data-voice-stop-btn], :has([aria-live])")) close();
            }}>
              {children}
            </div>
          </div>
        </div>, document.body,
      )}
    </>
  );
}
