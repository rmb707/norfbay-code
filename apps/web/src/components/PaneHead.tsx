import type { ReactNode } from "react";
import { ChevronLeft } from "lucide-react";

/** The top of a page or a computer that is shown, with the way back to the list. */
export function PaneHead({ title, onBack, children }: { title: string; onBack: () => void; children?: ReactNode }) {
  return (
    <div className="flex shrink-0 items-center gap-1 px-2.5 py-1.5">
      <button type="button" aria-label="Back to all pages and computers" onClick={onBack} className="nb-tool-btn">
        <ChevronLeft className="h-3.5 w-3.5" />
        All
      </button>
      <h3 className="min-w-0 flex-1 truncate text-[12px] font-medium text-[var(--fg)]" title={title}>
        {title}
      </h3>
      {children}
    </div>
  );
}
