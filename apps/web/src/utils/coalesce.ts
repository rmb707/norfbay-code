/**
 * Runs one at a time. Calls that arrive during a run share a single follow-up run, so a burst of
 * events costs two runs, and every caller still gets data fetched after it asked.
 */
export function coalesce(run: () => Promise<void>): () => Promise<void> {
  let current: Promise<void> | null = null;
  let queued: Promise<void> | null = null;
  const start = () => {
    current = run().finally(() => {
      current = null;
    });
    return current;
  };
  return () => {
    if (!current) return start();
    queued ??= current.catch(() => {}).then(() => {
      queued = null;
      return start();
    });
    return queued;
  };
}
