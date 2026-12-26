import { flowLines } from "../../led";
import type { ThreadTreeNode } from "../../types";

/** What threads wrote to their leader, a line for each. */
export function FlowLines({ content, leader, led, onOpen }: { content: string; leader: string; led: ThreadTreeNode[]; onOpen: (threadId: string) => void }) {
  return (
    <div data-flow="true" className="space-y-0.5">
      {flowLines(content).map((line, i) => {
        const tn = led.find((one) => one.thread.id === line.threadId);
        const added = tn?.lines_added ?? 0;
        const deleted = tn?.lines_deleted ?? 0;
        return (
          <button key={i} type="button" data-flow-line={line.threadId} onClick={() => onOpen(line.threadId)} className="flex w-full min-w-0 items-baseline gap-1 rounded-md px-1 py-0.5 text-left text-[12px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:items-center">
            <span className="max-w-[40%] shrink-0 truncate font-medium text-[var(--fg)]">{line.title}</span>
            <span aria-hidden="true" className="shrink-0 text-[var(--fg-subtle)]">›</span>
            <span className="max-w-[24%] shrink-0 truncate">{leader}:</span>
            <span className={`min-w-0 truncate ${line.failed ? "text-[var(--danger)]" : ""}`}>{line.what}</span>
            {(added > 0 || deleted > 0) && (
              <span className="shrink-0 tabular-nums">
                · <span className="text-[var(--success)]">+{added}</span>/<span className="text-[var(--danger)]">−{deleted}</span>
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
