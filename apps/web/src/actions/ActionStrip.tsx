import { Globe, RefreshCw, Square } from "lucide-react";
import { useState } from "react";
import { errorText } from "../api";
import { Tooltip } from "../components/Tooltip";
import { type ActionRun, describeRun, openAddress, openActions, projectActions, RUN_COLOR, startedHere } from "./actions";

/** Above the output of an action: how it goes, and what can be done about it. */
export function ActionStrip({ run }: { run: ActionRun }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    await work().catch((e) => setError(errorText(e)));
    setBusy(false);
  };
  const again = () =>
    act(async () => {
      const list = await projectActions.list(run.project_id, run.thread_id);
      const action = [...list.actions, ...list.suggested].find(({ id }) => id === run.action);
      if (action && !action.agreed) return openActions({ projectId: run.project_id, threadId: run.thread_id, action: run.action });
      startedHere.add(run.id);
      await projectActions.run(run.project_id, run.thread_id, run.action, run);
    });
  const running = run.status === "running";
  const primary =
    "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)] disabled:opacity-60 touch:h-11";
  return (
    <div
      data-action-strip={run.status}
      className="flex min-h-9 shrink-0 items-center gap-2 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-1 text-[11.5px] text-[var(--fg-muted)]"
    >
      <span
        aria-hidden
        className={`h-1.5 w-1.5 shrink-0 rounded-full ${running ? "motion-safe:animate-pulse" : ""}`}
        style={{ background: RUN_COLOR[run.status] }}
      />
      <span role="status" className="min-w-0 flex-1 truncate" title={run.command}>
        {error ? <span className="text-[var(--danger)]">{error}</span> : <span className="tabular-nums text-[var(--fg)]">{describeRun(run)}</span>}
        <span className="ml-2 font-mono text-[11px] text-[var(--fg-subtle)]">{run.command}</span>
      </span>
      {running ? (
        <>
          <Tooltip label="Restart" side="bottom">
            <button type="button" disabled={busy} aria-label={`Restart ${run.name}`} onClick={() => void again()} className="nb-tool-btn">
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
          <Tooltip label="Stop" side="bottom">
            <button type="button" disabled={busy} aria-label={`Stop ${run.name}`} onClick={() => void act(() => projectActions.stop(run.id))} className="nb-tool-btn">
              <Square className="h-3 w-3" />
            </button>
          </Tooltip>
          {run.url && (
            <button type="button" onClick={() => openAddress(run.url!)} className={primary}>
              <Globe aria-hidden className="h-3.5 w-3.5" /> Open
            </button>
          )}
        </>
      ) : (
        <button type="button" disabled={busy} onClick={() => void again()} className={primary}>
          <RefreshCw aria-hidden className="h-3.5 w-3.5" /> Run again
        </button>
      )}
    </div>
  );
}
