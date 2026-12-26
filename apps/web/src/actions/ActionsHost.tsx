import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import type { Toast } from "../components/Notices";
import { type ActionRun, openAddress, type ProjectSettings, shortAddress, showOutput, startedHere, type ToOpen } from "./actions";

const ProjectActions = lazy(() => import("./ProjectActions").then((m) => ({ default: m.ProjectActions })));

interface Props {
  titleOf: (projectId: string) => string;
  /** What someone looks at now: a run is only announced when its tab isn't in view. */
  terminalShown: boolean;
  onShowTerminal: (projectId: string) => void;
  onOpenAddress: (url: string) => void;
  onUseSettings: (projectId: string, settings: ProjectSettings) => Promise<unknown>;
  onNotify: (message: string, options?: { tone?: Toast["tone"]; actionLabel?: string; onAction?: () => void }) => void;
}

/** The dialog with a project's actions, and what everything else about them needs from the window. */
export function ActionsHost(props: Props) {
  const [at, setAt] = useState<ToOpen | null>(null);
  const now = useRef(props);
  now.current = props;

  useEffect(() => {
    const listeners: [string, (detail: never) => void][] = [
      ["nb-open-actions", (detail: ToOpen) => setAt(detail)],
      ["nb-show-action-output", (run: ActionRun) => now.current.onShowTerminal(run.project_id)],
      ["nb-open-address", (url: string) => now.current.onOpenAddress(url)],
      ["nb-action-run", (run: ActionRun) => announce(run, now.current)],
    ];
    const attached = listeners.map(([name, listen]) => {
      const onEvent = (e: Event) => listen((e as CustomEvent).detail as never);
      window.addEventListener(name, onEvent);
      return () => window.removeEventListener(name, onEvent);
    });
    return () => attached.forEach((detach) => detach());
  }, []);

  if (!at) return null;
  return (
    <ErrorBoundary scope="modal" label="Actions" resetKey={at.projectId} onDismiss={() => setAt(null)}>
      <Suspense fallback={null}>
        <ProjectActions key={`${at.projectId}:${at.threadId}:${at.action}`} at={at} projectTitle={props.titleOf(at.projectId)} onUseSettings={props.onUseSettings} onClose={() => setAt(null)} />
      </Suspense>
    </ErrorBoundary>
  );
}

function announce(run: ActionRun, { terminalShown, onNotify }: Props) {
  if (!startedHere.has(run.id)) return;
  if (run.status !== "running") startedHere.delete(run.id);
  if (terminalShown) return;
  if (run.url) onNotify(`${run.name} answers at ${shortAddress(run.url)}`, { tone: "success", actionLabel: "Open", onAction: () => openAddress(run.url!) });
  else if (run.status === "failed") onNotify(`${run.name} failed`, { tone: "danger", actionLabel: "Show output", onAction: () => showOutput(run) });
  else if (run.status === "ok") onNotify(`${run.name} finished`, { tone: "success" });
}
