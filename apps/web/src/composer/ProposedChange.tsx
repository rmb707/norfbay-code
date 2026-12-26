import { LINE_TONE } from "../components/DiffFileBody";

/** What an agent wants to change in files, in its question. Lines without a sign name the file the next ones belong to. */
export function ProposedChange({ text }: { text: string }) {
  const lines = text.split("\n").filter((line) => !line.startsWith("\\"));
  return (
    <div
      tabIndex={0}
      role="region"
      aria-label="Proposed change"
      data-proposed-change="true"
      className="mt-1.5 max-h-[30vh] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--bg)]/60 py-1.5 font-mono text-[12px] leading-relaxed text-[var(--fg)]"
    >
      {lines.map((line, i) => {
        // Where a part starts means nothing to a reader, only that lines are left out before it.
        if (line.startsWith("@@")) return i > 0 && /^[ +-]/.test(lines[i - 1]) && <div key={i} aria-hidden="true" className="mx-3 my-1 border-t border-dashed border-[var(--border)]" />;
        const kind = line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : line.startsWith(" ") ? "ctx" : null;
        if (!kind) return <div key={i} className="px-3 pt-1 text-[var(--fg-muted)] [overflow-wrap:anywhere]">{line}</div>;
        return (
          <div key={i} className={`flex px-3 whitespace-pre-wrap ${LINE_TONE[kind]}`}>
            <span className="w-4 shrink-0 text-[var(--fg-subtle)]">{line[0]}</span>
            <span className="min-w-0 [overflow-wrap:anywhere]">{line.slice(1)}</span>
          </div>
        );
      })}
    </div>
  );
}
