import { ChevronRight } from "lucide-react";
import { useState } from "react";
import type { TurnMeta } from "../turnFailure";

/** Under a message that an automation sent: which one, why now, and what the agent got with it. */
export function AutomationNote({ meta }: { meta: TurnMeta }) {
  const [open, setOpen] = useState(false);
  const { automation, why, sent, step = 1, steps = 1 } = meta;
  return (
    <div data-automation-note="true" className="mt-2 text-[11.5px] text-[var(--fg-muted)]">
      <p className="[overflow-wrap:anywhere]">
        {why ?? "Started by itself"} · {automation}
        {steps > 1 && `, step ${step} of ${steps}`}
      </p>
      {sent && (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="-mx-1.5 inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
        >
          <ChevronRight aria-hidden className={`h-3 w-3 transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
          What the agent got
        </button>
      )}
      {open && (
        <pre tabIndex={0} role="region" aria-label="What the agent got" className="nb-reveal mt-1.5 max-h-72 overflow-auto whitespace-pre-wrap rounded-xl bg-[var(--code-bg)] px-3 py-2 font-mono text-[11px] leading-[1.6] [overflow-wrap:anywhere]">
          {sent}
        </pre>
      )}
    </div>
  );
}
