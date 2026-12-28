import { ChevronRight, RefreshCw, Square, SquareTerminal } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { errorText } from "../api";
import { Tooltip } from "../components/Tooltip";
import type { TurnMeta } from "../turnFailure";
import { type ActionRun, openActions, projectActions, RUN_COLOR, showOutput } from "./actions";
import { noteSetup } from "./settingUp";

const OUTPUT_LINES = 12;

const SAYS: Record<"setup" | "cleanup", Record<ActionRun["status"], string>> = {
  setup: {
    waiting: "This copy isn't set up yet",
    running: "Setting up this copy",
    ok: "This copy is set up",
    failed: "The setup of this copy failed",
    stopped: "The setup of this copy was stopped",
    skipped: "This copy isn't set up: you went on without it",
  },
  cleanup: {
    waiting: "This copy will be cleaned up",
    running: "Cleaning up this copy",
    ok: "This copy was cleaned up",
    failed: "The cleanup of this copy failed",
    stopped: "The cleanup of this copy was stopped",
    skipped: "The cleanup of this copy didn't run",
  },
};

function took(run: ActionRun): string {
  const seconds = Math.round((Date.parse(run.ended_at ?? "") - Date.parse(run.started_at)) / 1000);
  if (run.status !== "ok" || !(seconds > 0)) return "";
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${seconds % 60} s`;
}

/** In the conversation: how the setup or cleanup of the thread's copy goes, and which files came along. */
export function RunNote({ note, text }: { note: TurnMeta; text: string }) {
  const [run, setRun] = useState<ActionRun | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const id = note.run;
  const read = useCallback(() => {
    if (!id) return;
    projectActions.read(id).then(
      ({ run }) => {
        setRun(run);
        noteSetup(run);
      },
      () => {}, // Without its run, the note still says what happened.
    );
  }, [id]);
  useEffect(() => {
    read();
    const onRun = (e: Event) => {
      if ((e as CustomEvent<ActionRun>).detail.id === id) read();
    };
    window.addEventListener("nb-action-run", onRun);
    window.addEventListener("nb-daemon-reconnected", read);
    return () => {
      window.removeEventListener("nb-action-run", onRun);
      window.removeEventListener("nb-daemon-reconnected", read);
    };
  }, [id, read]);
  const running = run?.status === "running";
  // An installation can take minutes. Its last line shows that it goes on.
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => !document.hidden && read(), 2000);
    return () => clearInterval(timer);
  }, [running, read]);

  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    await work().catch((e) => setError(errorText(e)));
    setBusy(false);
  };
  const again = (run: ActionRun) =>
    act(async () => {
      const { actions } = await projectActions.list(run.project_id, run.thread_id);
      const action = actions.find((action) => action.id === run.action);
      if (!action?.agreed) return openActions({ projectId: run.project_id, threadId: run.thread_id, action: run.action, stay: true });
      await projectActions.run(run.project_id, run.thread_id, run.action, run);
    });

  const lines = (run?.output ?? "").trimEnd().split("\n");
  const failed = run?.status === "failed";
  const setup = run?.action === "setup";
  const primary =
    "inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md bg-[var(--accent)] px-2.5 text-[11.5px] font-medium text-[var(--accent-fg)] disabled:opacity-60 touch:h-11";
  const says = !run ? text : `${SAYS[setup ? "setup" : "cleanup"][run.status]}${failed && run.exit_code !== null ? ` with code ${run.exit_code}` : ""}`;
  const files = (note.copied?.length ?? 0) + (note.left_out?.length ?? 0) > 0;
  return (
    <section data-run-note={run?.status ?? "note"} aria-label={says} className="my-1 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[12px]">
      <div className="flex min-h-7 items-center gap-2">
        <span
          aria-hidden
          className={`h-1.5 w-1.5 shrink-0 rounded-full ${running ? "motion-safe:animate-pulse" : ""}`}
          style={{ background: note.problem ? "var(--danger)" : run ? RUN_COLOR[run.status] : "var(--fg-subtle)" }}
        />
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
          <span role="status" className="min-w-0 font-medium text-[var(--fg)] [overflow-wrap:anywhere]">
            {says}
          </span>
          {run && (
            <span title={run.command} className="min-w-0 flex-1 basis-40 truncate font-mono text-[11px] text-[var(--fg-subtle)]">
              {run.command}
            </span>
          )}
        </div>
        {run && took(run) && <span className="shrink-0 tabular-nums text-[11px] text-[var(--fg-subtle)]">{took(run)}</span>}
        {run && running && (
          <>
            <Tooltip label="Show output">
              <button type="button" aria-label="Show output" onClick={() => showOutput(run)} className="nb-tool-btn">
                <SquareTerminal className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
            <Tooltip label="Stop">
              <button type="button" disabled={busy} aria-label={`Stop ${run.name}`} onClick={() => void act(() => projectActions.stop(run.id))} className="nb-tool-btn">
                <Square className="h-3 w-3" />
              </button>
            </Tooltip>
          </>
        )}
        {run && !running && run.output && !failed && (
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
            className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
          >
            <ChevronRight aria-hidden className={`h-3 w-3 transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
            Output
          </button>
        )}
        {run && setup && !running && run.status !== "ok" && (
          <button type="button" disabled={busy} onClick={() => void again(run)} className={primary}>
            {run.status === "waiting" || run.status === "skipped" ? "Run it" : <><RefreshCw aria-hidden className="h-3.5 w-3.5" /> Run again</>}
          </button>
        )}
      </div>
      {error && <p role="alert" className="mt-1 text-[11.5px] text-[var(--danger)]">{error}</p>}
      {running && lines.at(-1) && (
        <p aria-hidden className="mt-0.5 truncate ps-3.5 font-mono text-[11px] text-[var(--fg-subtle)]">
          {lines.at(-1)}
        </p>
      )}
      {run?.output && (failed || open) && !running && (
        <pre
          tabIndex={0}
          role="region"
          aria-label="Output"
          className="nb-reveal mt-1.5 max-h-72 overflow-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] px-3 py-2 font-mono text-[11px] leading-[1.6] text-[var(--fg-muted)] [overflow-wrap:anywhere]"
        >
          {(failed ? lines.slice(-OUTPUT_LINES) : lines).join("\n")}
        </pre>
      )}
      {files && (
        <div className="mt-1 space-y-0.5 ps-3.5 text-[11.5px] text-[var(--fg-muted)]">
          {!!note.copied?.length && (
            <p className="[overflow-wrap:anywhere]" title={note.copied.join("\n")}>
              Brought along {note.copied.slice(0, 3).join(", ")}
              {note.copied.length > 3 && ` and ${note.copied.length - 3} more`}
            </p>
          )}
          {note.left_out?.slice(0, 5).map(([file, why]) => (
            <p key={file} className="[overflow-wrap:anywhere]">
              Left out {file}: {why}
            </p>
          ))}
          {(note.left_out?.length ?? 0) > 5 && <p>And {note.left_out!.length - 5} more were left out.</p>}
        </div>
      )}
    </section>
  );
}
