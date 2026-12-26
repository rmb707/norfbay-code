import { Hourglass } from "lucide-react";
import { useEffect, useState } from "react";
import { Tooltip } from "../components/Tooltip";
import type { BackgroundTask } from "../types";

function minutes(since: number, now: number): string {
  const all = Math.max(0, Math.floor((now - since) / 60_000));
  if (all < 1) return "just started";
  return all < 60 ? `${all} min` : `${Math.floor(all / 60)} h ${all % 60} min`;
}

/** What the agent left running after its reply. It goes on by itself once that ends. */
export function BackgroundWork({ tasks, onStop }: { tasks: BackgroundTask[]; onStop: () => void }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  if (tasks.length === 0) return null;
  return (
    <section aria-label="Running in the background" data-background-work="true" className="nb-reveal flex items-start gap-2.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/60 px-3.5 py-2.5 text-[12.5px] text-[var(--fg-muted)]">
      <Hourglass aria-hidden="true" className="mt-0.5 size-3.5 shrink-0 text-[var(--accent)]" />
      <div className="min-w-0 flex-1">
        <ul className="space-y-0.5">
          {tasks.map((task) => (
            <li key={task.id} className="flex min-w-0 items-baseline gap-2">
              <span className="truncate text-[var(--fg)]" title={task.what}>{task.what || "A command"}</span>
              <span className="shrink-0 text-[11.5px] tabular-nums text-[var(--fg-subtle)]">{minutes(task.started_at_ms, now)}</span>
            </li>
          ))}
        </ul>
        <p className="mt-0.5 text-[11.5px] text-[var(--fg-subtle)]">Still running. The agent goes on when it ends, and you can write to it meanwhile.</p>
      </div>
      <Tooltip label="Stop what still runs" hint="The agent keeps what it has done" tone="danger" side="top">
        <button
          type="button"
          data-stop-background="true"
          onClick={onStop}
          className="shrink-0 rounded-md px-2 py-0.5 font-medium text-[var(--danger)] transition hover:bg-[var(--danger)]/12 touch:min-h-11 touch:px-3"
        >
          Stop
        </button>
      </Tooltip>
    </section>
  );
}
