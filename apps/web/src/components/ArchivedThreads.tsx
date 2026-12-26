import { Archive, Loader2, RotateCcw, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import type { Thread } from "../types";
import { DeleteThreadDialog } from "./DeleteForGood";
import { Tooltip } from "./Tooltip";

/** A project's archived threads, newest first, each with Restore and Delete. */
export function ArchivedThreads({
  projectId,
  version,
  onRestore,
  onDelete,
  onClose,
}: {
  projectId: string;
  /** Changes whenever the project's thread list does, so a new archive shows up here. */
  version: number;
  onRestore: (threadId: string) => Promise<void>;
  onDelete: (threadId: string) => Promise<void>;
  onClose: () => void;
}) {
  const [threads, setThreads] = useState<Thread[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<Thread | null>(null);
  const box = useRef<HTMLDivElement>(null);

  // It opens below the project's other threads, which in a long list is out of sight.
  const loaded = threads !== null || error !== null;
  useEffect(() => {
    box.current?.scrollIntoView({ block: "nearest" });
  }, [loaded]);

  useEffect(() => {
    let live = true;
    api
      .archivedThreads(projectId)
      .then((res) => {
        if (!live) return;
        setThreads(
          res.threads
            .filter((t) => t.status === "archived")
            .sort((a, b) => Date.parse(b.updated_at) - Date.parse(a.updated_at)),
        );
        setError(null);
      })
      .catch((e) => live && setError(errorText(e)));
    return () => {
      live = false;
    };
  }, [projectId, version]);

  const run = async (threadId: string, action: (threadId: string) => Promise<unknown>) => {
    setBusyId(threadId);
    try {
      await action(threadId);
      setThreads((prev) => prev?.filter((t) => t.id !== threadId) ?? null);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusyId(null);
      setDeleting(null);
    }
  };

  return (
    <div ref={box} data-archived-threads={projectId} className="mt-1 rounded-lg border border-[var(--border)] p-1">
      <div className="flex items-center gap-1.5 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--fg-subtle)]">
        <Archive className="h-3 w-3" />
        <span className="flex-1">Archived</span>
        <button
          type="button"
          aria-label="Close archived threads"
          onClick={onClose}
          className="inline-flex items-center justify-center rounded p-0.5 hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        >
          <X className="h-3 w-3" />
        </button>
      </div>
      {error && <p className="px-1.5 py-1 text-[11px] text-[var(--danger)]">{error}</p>}
      {!threads && !error && <p className="px-1.5 py-1 text-[11px] text-[var(--fg-subtle)]">Loading…</p>}
      {threads?.length === 0 && (
        <p className="px-1.5 py-1 text-[11px] text-[var(--fg-subtle)]">No archived threads.</p>
      )}
      <div className="max-h-64 overflow-y-auto">
        {threads?.map((t) => (
          <div key={t.id} className="flex items-center gap-1.5 rounded-md py-0.5 pl-1.5 pr-0.5 text-[12px] text-[var(--fg-muted)] touch:flex-wrap">
            <Tooltip label={t.title} hint={`Archived ${new Date(t.updated_at).toLocaleDateString()}`} side="right">
              <span className="min-w-0 flex-1 truncate touch:min-w-32 touch:text-[14px]">{t.title}</span>
            </Tooltip>
            <button
              type="button"
              data-restore-thread={t.id}
              disabled={busyId !== null}
              onClick={() => void run(t.id, onRestore)}
              className="inline-flex shrink-0 items-center gap-1 rounded-md px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)] disabled:opacity-50"
            >
              {busyId === t.id ? <Loader2 className="h-3 w-3 animate-spin" /> : <RotateCcw className="h-3 w-3" />}
              Restore
            </button>
            <Tooltip label="Delete for good" side="right">
              <button
                type="button"
                aria-label={`Delete ${t.title} for good`}
                data-delete-archived={t.id}
                disabled={busyId !== null}
                onClick={() => setDeleting(t)}
                className="inline-flex shrink-0 items-center justify-center rounded-md p-1 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:opacity-50"
              >
                <Trash2 className="h-3 w-3" />
              </button>
            </Tooltip>
          </div>
        ))}
      </div>
      {deleting && (
        <DeleteThreadDialog
          thread={deleting}
          onDelete={async () => {
            await onDelete(deleting.id);
            setThreads((prev) => prev?.filter((t) => t.id !== deleting.id) ?? null);
          }}
          onClose={() => setDeleting(null)}
        />
      )}
    </div>
  );
}
