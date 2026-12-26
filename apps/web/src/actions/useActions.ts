import { useCallback, useEffect, useState } from "react";
import { errorText } from "../api";
import { type ActionList, type ActionRun, projectActions } from "./actions";

/** The actions of a project in one place, kept up to date while they run. */
export function useActions(projectId: string | null, threadId: string | null) {
  const [list, setList] = useState<ActionList | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(() => {
    if (!projectId) return;
    projectActions.list(projectId, threadId).then(
      (found) => {
        setList(found);
        setError("");
      },
      (e) => setError(errorText(e)),
    );
  }, [projectId, threadId]);
  useEffect(() => {
    load();
    const onRun = (e: Event) => {
      if ((e as CustomEvent<ActionRun>).detail.project_id === projectId) load();
    };
    window.addEventListener("nb-action-run", onRun);
    window.addEventListener("nb-daemon-reconnected", load);
    return () => {
      window.removeEventListener("nb-action-run", onRun);
      window.removeEventListener("nb-daemon-reconnected", load);
    };
  }, [load, projectId]);
  return { list, error, load, setList };
}
