import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { agentsApi, type AgentJob } from "../codingAgents";
import { PRIMARY, QUIET } from "./SettingsRows";

// The terminal is a large part of the app, and most people see this once.
const AgentTerminal = lazy(() => import("./AgentTerminal"));

/** Installs an agent, or signs in to it, in a terminal right here. The command is shown before it runs. */
export function SetUpAgent({ id, name, step, command, onDone }: {
  id: string;
  name: string;
  step: "install" | "sign_in";
  command: string;
  /** Finds out whether it worked. */
  onDone: () => void | Promise<void>;
}) {
  const [job, setJob] = useState<AgentJob | null>(null);
  const [error, setError] = useState("");
  const [checking, setChecking] = useState(false);
  const running = job !== null && !job.error;
  const root = useRef<HTMLDivElement>(null);

  // It goes on when its window is closed or the page is loaded again, and can only be finished or stopped here.
  useEffect(() => {
    agentsApi.job(id).then(
      ({ job: found }) => {
        if (!found || found.error) return;
        setJob((mine) => mine ?? found);
        root.current?.closest("details")?.setAttribute("open", "");
      },
      () => {},
    );
  }, [id]);

  const done = async () => {
    setChecking(true);
    await onDone();
    setChecking(false);
  };

  useEffect(() => {
    if (!running) return;
    const look = () =>
      agentsApi.job(id).then(
        ({ job: next }) => {
          setJob(next);
          if (!next) void done();
          else if (next.error) setError(next.error);
        },
        (e) => setError(errorText(e)),
      );
    const timer = window.setInterval(() => void look(), 700);
    return () => window.clearInterval(timer);
  }, [id, running]);

  const start = async () => {
    setError("");
    try {
      await agentsApi.setUp(id, step);
      const { job } = await agentsApi.job(id);
      setJob(job);
      // It can be done already, or have failed.
      if (!job) await done();
      else if (job.error) setError(job.error);
    } catch (e) {
      setError(errorText(e));
    }
  };
  const stop = async () => {
    await agentsApi.stop(id).catch(() => {});
    setJob(null);
  };

  return (
    <div ref={root} data-set-up-agent={id} className="mt-1.5 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        {running ? (
          <>
            <span role="status" className="text-[11.5px] text-[var(--fg-muted)]">
              {step === "install" ? "Installing. This takes a minute." : "Follow the steps here. Your browser may open."}
            </span>
            <button type="button" onClick={() => void stop()} className={`${QUIET} ml-auto`}>Stop</button>
          </>
        ) : checking ? (
          <span role="status" className="text-[11.5px] text-[var(--fg-muted)]">
            {step === "install" ? "Installed. Checking it…" : "Checking the sign-in…"}
          </span>
        ) : (
          <>
            <button type="button" onClick={() => void start()} className={`${PRIMARY} text-xs touch:min-h-11`}>
              {step === "install" ? `Install ${name}` : `Sign in to ${name}`}
            </button>
            <code className="min-w-0 flex-1 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]" title={command}>{command}</code>
          </>
        )}
      </div>
      {running && job.terminal && (
        <Suspense fallback={<div className="h-56 rounded-xl border border-[var(--border)] bg-[var(--code-bg)]" />}>
          <AgentTerminal id={id} />
        </Suspense>
      )}
      {error && <p role="alert" className="text-[11.5px] text-[var(--danger)]">{error}</p>}
    </div>
  );
}
