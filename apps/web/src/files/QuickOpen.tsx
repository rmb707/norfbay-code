import { useEffect, useRef, useState } from "react";
import { FilePlus2, FileText, Search } from "lucide-react";
import { ApiError, errorText } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { findFiles, saveFile, type FoundFile, type Place } from "./fileApi";
import { recentFiles, relativePath, type FileTarget } from "./openFiles";

const MOST_SHOWN = 60;

/** What was typed, and the line behind a colon: `app.ts:42`. */
function wanted(typed: string): { name: string; line?: number } {
  const [, name, line] = /^(.*?)(?::(\d*)(?::\d*)?)?$/.exec(typed.trim())!;
  return { name: name.trim(), line: line ? Number(line) : undefined };
}

/** Opens a file by a part of its name. */
export function QuickOpen({ place, onOpen, onClose }: { place: Place; onOpen: (target: FileTarget) => void; onClose: () => void }) {
  const [typed, setTyped] = useState("");
  const [at, setAt] = useState(0);
  const [found, setFound] = useState<{ files: FoundFile[]; total: number; name: string } | null>(null);
  const [problem, setProblem] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  /** Enter came before the files for what is typed. The first of them opens once they are there, not one of those from before. */
  const enterWaits = useRef(false);
  const dialog = useModalDialog({ onClose, initialFocusRef: input });
  const { name, line } = wanted(typed);

  useEffect(() => {
    let current = true;
    const recent = recentFiles(place.root).map((path) => relativePath(place.root, path));
    findFiles(place.root, name, recent, MOST_SHOWN).then(
      ({ files, total }) => {
        if (!current) return;
        setFound({ files, total, name });
        setProblem("");
      },
      (err) => current && setProblem(errorText(err)),
    );
    return () => {
      current = false;
    };
  }, [place.root, name]);

  const files = found?.files ?? [];
  const isCurrent = found?.name === name;
  // A name with a folder or an ending can become a file.
  const fresh = isCurrent && files.length === 0 && /[^/\s]$/.test(name) && !name.startsWith("/") && !name.includes("..") ? name : null;
  const rows = files.length + (fresh ? 1 : 0);

  const open = (file: FoundFile) => {
    onClose();
    onOpen({ path: file.abs_path, from: line, focus: true });
  };
  useEffect(() => {
    if (!enterWaits.current || !isCurrent) return;
    enterWaits.current = false;
    if (files[0]) open(files[0]);
  }, [found]);
  const create = async (path: string) => {
    try {
      const made = await saveFile(place, { path: `${place.root}/${path}`, content: "" });
      onClose();
      onOpen({ path: made.path, focus: true });
    } catch (err) {
      setProblem(err instanceof ApiError && err.status === 409 ? `${path} is there already.` : errorText(err));
    }
  };
  const enter = () => {
    // Whoever went down the list means the row they see.
    if (!isCurrent && at === 0) enterWaits.current = true;
    else choose(at);
  };
  const choose = (index: number) => (files[index] ? open(files[index]) : fresh && void create(fresh));
  const moveTo = (index: number) => {
    setAt(index);
    list.current?.querySelector(`[data-quick-open-row="${index}"]`)?.scrollIntoView({ block: "nearest" });
  };

  const row = (index: number, icon: React.ReactNode, children: React.ReactNode) => (
    <div
      key={index}
      id={`nb-quick-open-${index}`}
      role="option"
      aria-selected={index === at}
      data-quick-open-row={index}
      onMouseMove={() => index !== at && setAt(index)}
      onMouseDown={(e) => e.preventDefault()}
      onClick={() => choose(index)}
      className={`flex h-9 cursor-pointer items-center gap-2.5 rounded-lg px-2.5 text-[13px] touch:h-12 ${index === at ? "bg-[var(--accent-soft)]" : ""}`}
    >
      {icon}
      {children}
    </div>
  );

  return (
    <div
      data-quick-open="true"
      className="nb-overlay flex items-start justify-center px-4 pt-[14vh] touch:px-2 touch:pt-2"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-label="Open a file"
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex w-full max-w-xl flex-col overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] focus:outline-none touch:max-h-[calc(100%-8px)]"
      >
        <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-3.5 py-2.5">
          <Search className="h-4 w-4 text-[var(--fg-subtle)]" />
          <input
            ref={input}
            value={typed}
            onChange={(e) => {
              enterWaits.current = false;
              setTyped(e.target.value);
              setAt(0);
              list.current?.scrollTo(0, 0);
            }}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if ((e.key === "ArrowDown" || e.key === "ArrowUp") && rows) moveTo((at + (e.key === "ArrowDown" ? 1 : -1) + rows) % rows);
              else if (e.key === "Enter") enter();
              else return;
              e.preventDefault();
            }}
            role="combobox"
            aria-label="Name of the file"
            aria-expanded="true"
            aria-controls="nb-quick-open-rows"
            aria-activedescendant={rows ? `nb-quick-open-${at}` : undefined}
            placeholder="Open a file by name"
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
            className="min-w-0 flex-1 bg-transparent text-[15px] text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:outline-none touch:h-9"
          />
        </div>
        <div ref={list} id="nb-quick-open-rows" role="listbox" aria-label="Files" className="max-h-[min(440px,60vh)] overflow-y-auto p-1.5 touch:max-h-none">
          {files.map((file, index) =>
            row(
              index,
              <FileText className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" />,
              <span className="flex min-w-0 flex-1 items-baseline gap-2">
                <span className="max-w-full shrink-0 truncate">{file.name}</span>
                <span className="min-w-0 truncate font-mono text-[11px] text-[var(--fg-subtle)]">{file.dir}</span>
                {line !== undefined && index === at && <span className="ml-auto shrink-0 text-[11px] tabular-nums text-[var(--fg-muted)]">Line {line}</span>}
              </span>,
            ),
          )}
          {fresh && row(files.length, <FilePlus2 className="h-4 w-4 shrink-0 text-[var(--accent)]" />, <span className="min-w-0 truncate">Create <span className="font-mono text-[12px]">{fresh}</span></span>)}
          {problem ? (
            <p role="alert" className="px-3 py-3 text-center text-[13px] text-[var(--danger)]">{problem}</p>
          ) : !found ? (
            <p role="status" className="px-3 py-3 text-center text-[13px] text-[var(--fg-subtle)]">Reading the project’s files…</p>
          ) : rows === 0 ? (
            <p role="status" className="px-3 py-3 text-center text-[13px] text-[var(--fg-subtle)]">{name ? `No file matches “${name}”` : "This project has no files yet."}</p>
          ) : (
            files.length > 0 && found.total > files.length && (
              <p className="px-2.5 py-1.5 text-[11px] tabular-nums text-[var(--fg-subtle)]">{found.total.toLocaleString()} files match. Type more of the name.</p>
            )
          )}
        </div>
      </div>
    </div>
  );
}
