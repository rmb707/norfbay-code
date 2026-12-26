import { Loader2, PencilLine } from "lucide-react";
import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import { shortMessage } from "../composer/message";
import type { TimelineItem } from "../types";
import { ActionDialog } from "./ActionDialog";
import { FileChanges } from "./CheckpointRewindBar";

type Preview = Awaited<ReturnType<typeof api.previewRewind>>;

/** Goes back to a sent message to write it anew. Says what is deleted, and asks about the files when they changed since. */
export function EditFromHere({
  threadId,
  message,
  onConfirm,
  onClose,
}: {
  threadId: string;
  message: TimelineItem;
  /** Throws when it fails. */
  onConfirm: (putFilesBack: boolean) => Promise<void>;
  onClose: () => void;
}) {
  const [preview, setPreview] = useState<Preview | null>(null);
  const [filesBack, setFilesBack] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let current = true;
    api.previewRewind(threadId, message.id).then(
      (found) => current && setPreview(found),
      (e) => current && setError(errorText(e)),
    );
    return () => {
      current = false;
    };
  }, [threadId, message.id]);

  const confirm = async () => {
    setBusy(true);
    setError("");
    try {
      await onConfirm(filesBack);
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  const files = preview?.files;
  const later = preview?.later ?? 0;
  const choices = [
    { back: false, title: "Keep the files as they are", hint: "Only the conversation goes back." },
    { back: true, title: "Put the files back too", hint: files?.blocked ?? "As they were before this message, your own changes included." },
  ];
  return (
    <ActionDialog
      title="Edit from here"
      icon={<PencilLine className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="button"
          data-edit-from-here-confirm="true"
          autoFocus
          disabled={busy || !preview}
          onClick={() => void confirm()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" />}
          {busy ? "Going back…" : "Edit message"}
        </button>
      }
    >
      <p dir="auto" className="line-clamp-2 border-l-2 border-[var(--border-strong)] pl-3 text-[var(--fg-muted)] [overflow-wrap:anywhere]">{shortMessage(message.content, 200)}</p>
      {!preview && !error && (
        <p className="flex items-center gap-1.5 text-[var(--fg-muted)]">
          <Loader2 className="h-3.5 w-3.5 motion-safe:animate-spin" /> Looking at what changed since…
        </p>
      )}
      {preview && (
        <p>
          It goes back into the message box.{" "}
          {later > 0 && `The ${later === 1 ? "message" : `${later.toLocaleString()} messages`} after it ${later === 1 ? "is" : "are"} deleted for good.`}
        </p>
      )}
      {files && (
        <fieldset disabled={busy} className="space-y-1">
          <legend className="sr-only">What happens to the files</legend>
          {choices.map(({ back, title, hint }) => (
            <label
              key={title}
              className={`flex items-start gap-2.5 rounded-lg border px-2.5 py-2 ${
                filesBack === back ? "border-[var(--accent)]/50 bg-[var(--accent-soft)]" : "border-[var(--border)] hover:bg-[var(--surface-hover)]"
              } ${back && files.blocked ? "opacity-60" : "cursor-pointer"}`}
            >
              <input
                type="radio"
                name="nb-edit-files"
                data-edit-files={back ? "back" : "keep"}
                checked={filesBack === back}
                disabled={back && files.blocked !== null}
                onChange={() => setFilesBack(back)}
                className="mt-0.5 h-4 w-4 shrink-0 accent-[var(--accent)]"
              />
              <span>
                <span className="font-medium">{title}</span>
                <span className="block text-[var(--fg-muted)]">{hint}</span>
              </span>
            </label>
          ))}
        </fieldset>
      )}
      {files && filesBack && <FileChanges files={files.changes} />}
      {error && (
        <p role="alert" className="whitespace-pre-wrap text-[var(--danger)] [overflow-wrap:anywhere]">
          {error}
        </p>
      )}
    </ActionDialog>
  );
}
