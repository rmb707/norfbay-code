import { useEffect, useRef, useState } from "react";
import { FileText } from "lucide-react";
import { api, errorText } from "../api";
import { findFiles, type FoundFile } from "../files/fileApi";

/** The page asks for a file: one from this device, or one of the project. */
export function FilesWanted({ sessionId, several, root, onChoose, onCancel }: { sessionId: string; several: boolean; /** The project's folder on the computer that runs NB Code. */ root: string; onChoose: (paths: string[]) => void; onCancel: () => void }) {
  const [searching, setSearching] = useState(false);
  const [name, setName] = useState("");
  const [files, setFiles] = useState<FoundFile[]>([]);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const pickRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!searching) return;
    let current = true;
    findFiles(root, name.trim(), [], 30).then(
      ({ files }) => current && setFiles(files),
      (err) => current && setProblem(errorText(err)),
    );
    return () => {
      current = false;
    };
  }, [searching, root, name]);

  const upload = async (picked: File[]) => {
    if (picked.length === 0) return;
    setBusy(true);
    setProblem("");
    try {
      const sent = await Promise.all(picked.map((file) => api.browserFile(sessionId, file)));
      onChoose(sent.map((file) => file.path));
    } catch (err) {
      setProblem(`The file could not be sent: ${errorText(err)}`);
      setBusy(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-label="The page asks for a file"
      onKeyDown={(e) => {
        if (e.key !== "Escape") return;
        e.stopPropagation();
        onCancel();
      }}
      style={{ boxShadow: "var(--shadow-popover)" }}
      className="nb-pop absolute inset-x-0 top-6 z-20 mx-auto w-[min(360px,calc(100%-24px))] space-y-3 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal)] p-3.5 text-[12.5px] text-[var(--fg)]"
    >
      <p className="font-medium">{several ? "The page asks for files" : "The page asks for a file"}</p>
      {searching && (
        <div>
          <input
            autoFocus
            value={name}
            onChange={(e) => setName(e.target.value)}
            aria-label="Name of a file in the project"
            placeholder="Name of a file in the project"
            spellCheck={false}
            className="h-8 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none touch:h-11"
          />
          <ul aria-label="Files of the project" className="mt-1.5 max-h-44 overflow-y-auto">
            {files.map((file) => (
              <li key={file.abs_path}>
                <button type="button" onClick={() => onChoose([file.abs_path])} className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-left hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] touch:min-h-11">
                  <FileText className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
                  <span className="shrink-0">{file.name}</span>
                  <span className="min-w-0 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{file.dir}</span>
                </button>
              </li>
            ))}
            {files.length === 0 && name.trim() && <li className="px-2 py-1 text-[var(--fg-subtle)]">No file has this name</li>}
          </ul>
        </div>
      )}
      {problem && (
        <p role="alert" className="text-[12px] text-[var(--danger)]">
          {problem}
        </p>
      )}
      <input ref={pickRef} type="file" multiple={several} hidden onChange={(e) => void upload(Array.from(e.target.files ?? []))} />
      <div className="flex flex-wrap justify-end gap-2">
        <button type="button" onClick={onCancel} className="h-8 rounded-lg px-3 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
          Cancel
        </button>
        {!searching && (
          <button type="button" onClick={() => setSearching(true)} className="h-8 rounded-lg border border-[var(--border-strong)] px-3 font-medium hover:bg-[var(--surface-hover)] touch:h-11">
            From the project
          </button>
        )}
        <button type="button" autoFocus={!searching} disabled={busy} onClick={() => pickRef.current?.click()} className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45 touch:h-11">
          {busy ? "Sending…" : "From this device"}
        </button>
      </div>
    </div>
  );
}
