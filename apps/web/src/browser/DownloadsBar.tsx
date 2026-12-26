import { useState } from "react";
import { Download as DownloadIcon, Loader2, Paperclip, X } from "lucide-react";
import { errorText } from "../api";
import type { Download } from "../types";
import { SaveLink } from "../files/FileItems";
import { attachFiles } from "./attachFile";

/** Files the page gave out, for as long as someone cares. */
export function DownloadsBar({ files, draft, onAdded, onNotify }: { files: Download[]; draft: string; onAdded: () => void; onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void }) {
  const [closedAt, setClosedAt] = useState(0);
  const shown = files.slice(closedAt).slice(-3);
  if (shown.length === 0) return null;

  const attach = async (path: string) => {
    try {
      await attachFiles(draft, [path]);
      onAdded();
    } catch (err) {
      onNotify(`The file could not be added: ${errorText(err)}`, { tone: "danger" });
    }
  };

  return (
    <div role="region" aria-label="Downloads" className="nb-reveal flex shrink-0 items-start gap-2 border-t border-[var(--border)] px-3 py-1.5 text-[12px] text-[var(--fg)]">
      <ul className="min-w-0 flex-1" aria-live="polite">
        {shown.map((file, at) => (
          <li key={`${file.name}-${at}`} data-download={file.state} className="flex min-h-7 items-center gap-2">
            {file.state === "running" ? <Loader2 className="h-3.5 w-3.5 shrink-0 text-[var(--accent)] motion-safe:animate-spin" /> : <DownloadIcon className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />}
            {file.path ? (
              <SaveLink path={file.path} name={file.name} title="Save it on this device" className="min-w-0 truncate font-medium hover:text-[var(--accent)] hover:underline">
                {file.name}
              </SaveLink>
            ) : (
              <span className="min-w-0 truncate font-medium">{file.name}</span>
            )}
            <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">{{ running: "Downloading…", failed: "Didn't finish", done: file.path ? "" : "In your Downloads folder" }[file.state]}</span>
            {file.path && (
              <button type="button" onClick={() => void attach(file.path!)} className="nb-tool-btn ml-auto">
                <Paperclip className="h-3 w-3" />
                Add to message
              </button>
            )}
          </li>
        ))}
      </ul>
      <button type="button" aria-label="Hide downloads" title="Hide" onClick={() => setClosedAt(files.length)} className="nb-tool-btn">
        <X className="h-3 w-3" />
      </button>
    </div>
  );
}
