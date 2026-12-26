import { AlertCircle } from "lucide-react";
import { CopyButton } from "./CopyButton";

/** Under a reply that only exists in memory so far, for instance because the disk is full. */
export function UnsavedNotice({ reason, text }: { reason: string; text: string }) {
  return (
    <div role="alert" data-unsaved="true" className="flex max-w-[640px] items-start gap-2 rounded-xl border border-[var(--danger)]/35 bg-[var(--danger)]/8 px-3.5 py-3 text-[13px]">
      <AlertCircle aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-[var(--danger)]" />
      <div className="min-w-0">
        <p className="font-medium [overflow-wrap:anywhere]">This reply is not saved: {reason}.</p>
        <p className="mt-0.5 text-[var(--fg-muted)]">NB Code keeps trying while it is open. Copy the reply if you have to quit before this warning is gone.</p>
        <CopyButton
          text={text}
          label="Copy reply"
          className="mt-2.5 inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] px-3 py-1.5 text-[12px] font-medium transition hover:bg-[var(--surface-hover)] active:scale-[0.98] touch:min-h-11"
        />
      </div>
    </div>
  );
}
