import { useEffect, useRef, type ReactNode } from "react";
import { X } from "lucide-react";

/** Something a page gave, shown in its place until it is closed. */
export function ResultView({ title, about, onClose, children, actions }: { title: string; about: string; onClose: () => void; children: ReactNode; actions: ReactNode }) {
  const ref = useRef<HTMLElement>(null);
  useEffect(() => ref.current?.focus(), []);
  return (
    <section
      ref={ref}
      tabIndex={-1}
      aria-label={title}
      onKeyDown={(e) => {
        if (e.key !== "Escape") return;
        e.stopPropagation();
        onClose();
      }}
      className="nb-reveal absolute inset-0 z-20 flex flex-col bg-[var(--surface)] text-[12.5px] text-[var(--fg)] focus:outline-none"
    >
      <header className="flex shrink-0 items-center gap-2 py-1.5 pl-3 pr-1.5">
        <h3 className="min-w-0 truncate font-semibold">{title}</h3>
        <span className="min-w-0 flex-1 truncate text-[11.5px] tabular-nums text-[var(--fg-subtle)]">{about}</span>
        <button type="button" aria-label="Back to the page" title="Back to the page" onClick={onClose} className="nb-tool-btn">
          <X className="h-3.5 w-3.5" />
        </button>
      </header>
      {children}
      <footer className="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-[var(--border)] px-3 py-2">{actions}</footer>
    </section>
  );
}

export const PRIMARY = "h-8 rounded-lg bg-[var(--accent)] px-3 text-[12px] font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45 touch:h-11";
