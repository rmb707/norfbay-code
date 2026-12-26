import { AlertTriangle, X } from "lucide-react";

/** Errors of a page someone is building, with the way to get them fixed. */
export function ProblemsBar({ count, onFix, onShow, onClose }: { count: number; onFix: () => void; onShow: () => void; onClose: () => void }) {
  return (
    <div role="status" className="nb-reveal flex shrink-0 items-center gap-2 border-t border-[var(--border)] py-1 pl-3 pr-1.5 text-[12px] text-[var(--fg)]">
      <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-[var(--danger)]" />
      <button type="button" onClick={onShow} title="Show them" className="min-w-0 truncate tabular-nums hover:underline">
        {count === 1 ? "1 error on this page" : `${count} errors on this page`}
      </button>
      <button type="button" onClick={onFix} className="nb-tool-btn ml-auto shrink-0 !text-[var(--accent)]">
        Ask the agent to fix
      </button>
      <button type="button" aria-label="Hide the errors" title="Hide" onClick={onClose} className="nb-tool-btn">
        <X className="h-3 w-3" />
      </button>
    </div>
  );
}
