import { ChevronRight, RotateCcw } from "lucide-react";
import { CopyButton } from "../components/CopyButton";
import type { UndonePart } from "../types";
import { count } from "./changes";
import { changedLines, textOfPart } from "./hunkReview";

const BUTTON = "inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 font-medium text-[var(--accent)] hover:bg-[var(--surface-hover)] touch:h-11";

/** The first line that went away with it, or that came back. */
const summary = (patch: string) => {
  const lines = changedLines(patch).filter((line) => line.slice(1).trim());
  return lines.find((line) => line.startsWith("+")) ?? lines[0] ?? "Empty lines";
};

interface Props {
  /** The last one undone comes last. */
  parts: UndonePart[];
  isOpen: boolean;
  busy: boolean;
  onToggle: () => void;
  onRestore: (part: UndonePart) => void;
}

/** Every part that was undone, until it is back in its file. */
export function UndoneParts({ parts, isOpen, busy, onToggle, onRestore }: Props) {
  return (
    <section data-undone-parts={parts.length} className="rounded-lg border border-[var(--border)] bg-[var(--surface)] text-[11.5px]">
      <div className="flex items-center justify-between gap-2 px-1.5 py-1">
        <button type="button" aria-expanded={isOpen} onClick={onToggle} className="flex h-7 min-w-0 items-center gap-1.5 rounded-md px-1 font-medium touch:h-11">
          <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform ${isOpen ? "rotate-90" : ""}`} />
          {count(parts.length, "undone part")}
        </button>
        <button type="button" data-undone-restore-last="true" title="Restore the last one (u)" disabled={busy} onClick={() => onRestore(parts[parts.length - 1])} className={BUTTON}>
          <RotateCcw className="h-3 w-3 shrink-0" />
          Restore last
          <kbd className="hidden rounded border border-[var(--border)] px-1 font-mono text-[10px] text-[var(--fg-muted)] sm:inline">u</kbd>
        </button>
      </div>
      {isOpen && (
        <ul className="max-h-72 overflow-y-auto border-t border-[var(--border)]">
          {[...parts].reverse().map((part) => (
            <li key={part.id} data-undone-part={part.id} className="flex flex-wrap items-center gap-x-2 border-b border-[var(--border)] px-2.5 py-1 last:border-b-0">
              <div className="min-w-0 flex-1 basis-40 font-mono text-[11px]">
                <p title={part.path} className="truncate">{part.path}</p>
                <p className="truncate text-[var(--fg-muted)]">{summary(part.patch)}</p>
              </div>
              <CopyButton text={() => textOfPart(part.patch)} label="Copy text" className={BUTTON} />
              <button type="button" data-undone-restore="true" disabled={busy} onClick={() => onRestore(part)} className={BUTTON}>
                Restore
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
