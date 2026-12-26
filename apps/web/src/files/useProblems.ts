import { useCallback, useEffect, useState } from "react";
import { errorText } from "../api";
import { codeApi, type DiagnosticsSnapshot } from "./codeApi";

/** A language server can take minutes to read a large project. */
const ASK_AGAIN = 2000;

export interface Problems {
  found: DiagnosticsSnapshot | null;
  loading: boolean;
  error: string | null;
  reload: () => void;
}

/** What the language servers say about a file, or about the files changed last. Asks again after every reply and until the servers are done. */
export function useProblems(projectId: string, threadId: string | undefined, path: string | undefined, on = true, version: unknown = null): Problems {
  const [found, setFound] = useState<DiagnosticsSnapshot | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [asked, setAsked] = useState(0);
  const reload = useCallback(() => setAsked((n) => n + 1), []);

  useEffect(() => {
    window.addEventListener("nb-turn-complete", reload);
    return () => window.removeEventListener("nb-turn-complete", reload);
  }, [reload]);
  useEffect(() => setFound(null), [projectId, threadId, path, on]);
  useEffect(() => {
    if (!on) return;
    let current = true;
    let timer = 0;
    const ask = async () => {
      setLoading(true);
      try {
        const next = await codeApi.diagnostics(projectId, { path, threadId });
        if (!current) return;
        setFound(next);
        setError(null);
        if (next.servers.some((server) => server.state === "working")) timer = window.setTimeout(ask, ASK_AGAIN);
      } catch (e) {
        if (current) setError(errorText(e));
      } finally {
        if (current) setLoading(false);
      }
    };
    void ask();
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [projectId, threadId, path, on, asked, version]);

  return { found, loading, error, reload };
}
