import { useEffect, useState } from "react";
import { Loader2, Plus, RotateCcw } from "lucide-react";
import { api, errorText } from "../api";
import type { FileChange, RewindMode, TurnCheckpoint } from "../types";
import { ActionDialog, Code } from "./ActionDialog";

const MODES: { mode: RewindMode; title: string; description: string }[] = [
  { mode: "code_and_chat", title: "Files and chat", description: "Both go back to this point." },
  { mode: "code_only", title: "Files only", description: "The chat stays as it is." },
  { mode: "chat_only", title: "Chat only", description: "Your files stay as they are." },
];
const CHANGE = { restored: "comes back", removed: "is removed", changed: "changes back" };

function when(iso: string): string {
  const minutes = Math.floor((Date.now() - Date.parse(iso)) / 60_000);
  if (minutes < 1) return "Just now";
  if (minutes < 60) return `${minutes} min ago`;
  if (minutes < 60 * 24) return `${Math.floor(minutes / 60)} h ago`;
  return new Date(iso).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** The files that a rewind changes. */
export function FileChanges({ files }: { files: FileChange[] }) {
  return (
    <>
      <p className="font-medium tabular-nums">
        {files.length === 1 ? "1 file changes" : `${files.length.toLocaleString()} files change`}
      </p>
      <ul className="mt-1 max-h-36 space-y-0.5 overflow-y-auto">
        {files.slice(0, 200).map((file) => (
          <li key={file.path}>
            <Code>{file.path}</Code>{" "}
            <span className={file.change === "removed" ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"}>{CHANGE[file.change]}</span>
          </li>
        ))}
        {files.length > 200 && <li className="text-[var(--fg-muted)]">and {(files.length - 200).toLocaleString()} more</li>}
      </ul>
      <p className="mt-1.5 text-[var(--fg-muted)]">Your files as they are now are kept as a checkpoint first.</p>
    </>
  );
}

/** Says which files change and what is deleted before a rewind does it. `onConfirm` throws when it fails. */
export function RewindDialog({
  checkpoint,
  onConfirm,
  onClose,
}: {
  checkpoint: TurnCheckpoint;
  onConfirm: (mode: RewindMode) => Promise<void>;
  onClose: () => void;
}) {
  // A checkpoint made by hand belongs to no message, so there is no point in the chat to go back to.
  const hasChat = Boolean(checkpoint.timeline_item_id);
  const [mode, setMode] = useState<RewindMode>(hasChat ? "code_and_chat" : "code_only");
  const [files, setFiles] = useState<FileChange[] | null>(null);
  const [filesError, setFilesError] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let current = true;
    api.checkpointChanges(checkpoint.thread_id, checkpoint.id).then(
      (answer) => current && setFiles(answer.files),
      (err) => current && setFilesError(errorText(err)),
    );
    return () => {
      current = false;
    };
  }, [checkpoint]);

  const rewind = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await onConfirm(mode);
      onClose();
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title="Rewind"
      icon={<RotateCcw className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="button"
          data-rewind-confirm="true"
          disabled={busy}
          onClick={() => void rewind()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {busy ? "Rewinding…" : "Rewind"}
        </button>
      }
    >
      <div data-checkpoint-rewind-popover="true" className="space-y-3">
        <p className="break-words text-[var(--fg-muted)]">
          To <span className="font-medium text-[var(--fg)]">{checkpoint.label}</span>,{" "}
          <time dateTime={checkpoint.created_at} title={new Date(checkpoint.created_at).toLocaleString()}>
            {when(checkpoint.created_at).toLowerCase()}
          </time>
          .
        </p>
        {hasChat && (
          <fieldset disabled={busy} className="space-y-1">
            <legend className="sr-only">What goes back</legend>
            {MODES.map((option) => (
              <label
                key={option.mode}
                className={`flex cursor-pointer items-center gap-2.5 rounded-lg border px-2.5 py-2 ${
                  mode === option.mode ? "border-[var(--accent)]/50 bg-[var(--accent-soft)]" : "border-[var(--border)] hover:bg-[var(--surface-hover)]"
                }`}
              >
                <input
                  type="radio"
                  name="nb-rewind-mode"
                  data-rewind-option={option.mode}
                  checked={mode === option.mode}
                  onChange={() => setMode(option.mode)}
                  className="h-4 w-4 shrink-0 accent-[var(--accent)]"
                />
                <span>
                  <span className="font-medium">{option.title}</span>
                  <span className="text-[var(--fg-muted)]"> · {option.description}</span>
                </span>
              </label>
            ))}
          </fieldset>
        )}
        {mode !== "chat_only" && (
          <div data-rewind-files="true">
            {filesError ? (
              <p className="text-[var(--warning)]">The files that change could not be listed: {filesError}</p>
            ) : !files ? (
              <p className="flex items-center gap-1.5 text-[var(--fg-muted)]">
                <Loader2 className="h-3.5 w-3.5 animate-spin" /> Checking which files change…
              </p>
            ) : files.length === 0 ? (
              <p>Your files are already as they were then.</p>
            ) : (
              <FileChanges files={files} />
            )}
          </div>
        )}
        {mode !== "code_only" && (
          <p data-rewind-chat="true" className="text-[var(--warning)]">
            Your message at this point goes back into the message box. It and everything after it are deleted from the chat for good.
          </p>
        )}
        {error && (
          <p role="alert" className="whitespace-pre-wrap break-words text-[var(--danger)]">
            {error}
          </p>
        )}
      </div>
    </ActionDialog>
  );
}

export function CheckpointList({
  checkpoints,
  onRewind,
  onCreate,
}: {
  /** Newest first. */
  checkpoints: TurnCheckpoint[];
  onRewind: (checkpoint: TurnCheckpoint) => void;
  /** Throws when it fails. */
  onCreate: () => Promise<void>;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");

  const save = async () => {
    setSaving(true);
    setError("");
    try {
      await onCreate();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <div className="flex items-center justify-between gap-2 py-1.5 pl-3 pr-1.5">
        <h2 className="text-[12.5px] font-semibold">Checkpoints</h2>
        <button type="button" disabled={saving} onClick={() => void save()} className="nb-tool-btn">
          {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Plus className="h-3.5 w-3.5" />}
          {saving ? "Saving…" : "Save one now"}
        </button>
      </div>
      {error && (
        <p role="alert" className="break-words px-3 pb-2 text-[var(--danger)]">
          {error}
        </p>
      )}
      {checkpoints.length === 0 ? (
        <p className="px-3 pb-5 pt-3 text-center text-[var(--fg-muted)]">
          None yet. NB Code keeps a copy of your files before each message, so you can go back.
        </p>
      ) : (
        <ul className="max-h-[min(420px,60dvh)] overflow-y-auto">
          {checkpoints.map((checkpoint) => (
            <li key={checkpoint.id}>
              <button
                type="button"
                data-checkpoint-row={checkpoint.id}
                aria-label={`Rewind to ${checkpoint.label}`}
                onClick={() => onRewind(checkpoint)}
                className="group flex w-full items-center gap-2 rounded-lg px-3 py-1.5 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] focus-visible:outline-none touch:min-h-11"
              >
                <span className="min-w-0 flex-1">
                  <span className="block truncate" title={checkpoint.label}>
                    {checkpoint.label}
                  </span>
                  <span className="block truncate text-[11px] tabular-nums text-[var(--fg-subtle)]">
                    <time dateTime={checkpoint.created_at} title={new Date(checkpoint.created_at).toLocaleString()}>
                      {when(checkpoint.created_at)}
                    </time>
                    {checkpoint.branch && ` · on ${checkpoint.branch}`}
                  </span>
                </span>
                <RotateCcw className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] group-hover:text-[var(--fg)]" />
              </button>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
