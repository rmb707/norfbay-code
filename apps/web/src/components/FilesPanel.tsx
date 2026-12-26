import { ChevronRight, FileText, Folder, Plus, RefreshCw, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorText } from "../api";
import { closeDocument, documentKey } from "../files/documents";
import { FileTabs } from "../files/FileTabs";
import { FileView } from "../files/FileView";
import { closeFile, openFile, recentFiles, relativePath, showFileList, useLarge, useOpenFiles, useTarget } from "../files/openFiles";
import { findFiles, type Place } from "../files/fileApi";
import { codeApi } from "../files/codeApi";
import { useProblems } from "../files/useProblems";
import type { FsListPayload } from "../types";
import { CodemapView } from "./CodemapView";
import { FullWindow } from "./FullWindow";
import { ProblemsList } from "./ProblemsList";
import { Tooltip } from "./Tooltip";

const MOST_HITS = 200;
type Hits = Awaited<ReturnType<typeof findFiles>>;

interface Props {
  projectId: string;
  /** Set when the thread works in its own copy of the project. */
  threadId?: string;
  root: string;
  /** The message that comments on files go out with. */
  draft: string;
  onNotify: (msg: string, options?: { tone?: "danger" }) => void;
}

/** The project's files: a list with a search, or the file that was chosen from it. */
export function FilesPanel(props: Props) {
  return <Files key={`${props.projectId}:${props.threadId ?? ""}:${props.root}`} {...props} />;
}

function Files({ projectId, threadId, root, draft, onNotify }: Props) {
  const place = useMemo<Place>(() => ({ projectId, threadId, root }), [projectId, threadId, root]);
  const { files, active } = useOpenFiles(root);
  const target = useTarget(root);
  const [fullWindow, setFullWindow] = useState(false);
  const large = useLarge();
  // One editor for each file, or what was typed in one would be missing in the other.
  const isLarge = large && active && documentKey(large.place, large.target.path) === documentKey(place, active);
  const close = (path: string) => {
    closeFile(root, path);
    void closeDocument(documentKey(place, path));
    if (files.length === 1) setFullWindow(false);
  };
  const view = active && !isLarge && (
    <div className="flex h-full min-h-0 flex-col">
      {files.length > 1 && (
        <FileTabs files={files} active={active} keyOf={(path) => documentKey(place, path)} onSelect={(path) => openFile(root, { path })} onClose={close} />
      )}
      <div className="min-h-0 flex-1">
        <FileView
          key={active}
          place={place}
          path={active}
          goTo={target?.path === active ? target : undefined}
          draft={draft}
          where={fullWindow ? "window" : "panel"}
          onFullWindow={() => setFullWindow(!fullWindow)}
          onBack={() => {
            setFullWindow(false);
            showFileList(root);
            window.requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-file-row="${CSS.escape(active)}"]`)?.focus());
          }}
          onClose={() => close(active)}
          onNotify={onNotify}
        />
      </div>
    </div>
  );
  return (
    <>
      {/* Stays behind an open file, so the way back leads to the same folders. */}
      <div hidden={Boolean(active)} className="h-full">
        <FileList projectId={projectId} threadId={threadId} root={root} />
      </div>
      {fullWindow && view ? <FullWindow label="File" onClose={() => setFullWindow(false)}>{view}</FullWindow> : view}
    </>
  );
}

type FilesSubView = "files" | "codemap" | "problems";

function FileList({ projectId, threadId, root }: { projectId: string; threadId?: string; root: string }) {
  const [subView, setSubView] = useState<FilesSubView>("files");
  const [known, setKnown] = useState(0);
  const problems = useProblems(projectId, threadId, undefined, subView === "problems");
  const errors = problems.found?.error_count ?? known;
  useEffect(() => {
    if (problems.found) setKnown(problems.found.error_count);
  }, [problems.found]);
  const [query, setQuery] = useState("");
  const [folders, setFolders] = useState<Record<string, FsListPayload | { error: string }>>({});
  const [open, setOpen] = useState<Set<string>>(() => new Set([root]));
  const [hits, setHits] = useState<Hits | { error: string } | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const openRef = useRef(open);
  openRef.current = open;

  const read = useCallback((path: string) => {
    api.listDir(path, true).then(
      (folder) => setFolders((prev) => ({ ...prev, [path]: folder })),
      (err) => setFolders((prev) => ({ ...prev, [path]: { error: errorText(err) } })),
    );
  }, []);

  const refresh = useCallback(() => openRef.current.forEach(read), [read]);
  const refreshProblems = useCallback(() => {
    // Only what is known: a look at the files is no reason to start language servers.
    codeApi.diagnostics(projectId, { threadId, known: true }).then(
      (found) => setKnown(found.error_count),
      () => {},
    );
  }, [projectId, threadId]);
  useEffect(() => {
    refresh();
    const onRefresh = () => {
      refresh();
      refreshProblems();
    };
    window.addEventListener("nb-turn-complete", onRefresh);
    window.addEventListener("focus", onRefresh);
    return () => {
      window.removeEventListener("nb-turn-complete", onRefresh);
      window.removeEventListener("focus", onRefresh);
    };
  }, [refresh, refreshProblems]);
  // The number is of the last look, and files may have changed since.
  useEffect(() => {
    if (subView !== "problems") refreshProblems();
  }, [subView, refreshProblems]);

  const wanted = query.trim();
  useEffect(() => {
    if (!wanted) return setHits(null);
    let current = true;
    const timer = window.setTimeout(() => {
      findFiles(root, wanted, recentFiles(root).map((path) => relativePath(root, path)), MOST_HITS).then(
        (found) => current && setHits(found),
        (err) => current && setHits({ error: errorText(err) }),
      );
    }, 120);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [root, wanted]);

  const toggle = (path: string) => {
    if (!open.has(path)) read(path);
    setOpen((prev) => {
      const next = new Set(prev);
      if (!next.delete(path)) next.add(path);
      return next;
    });
  };

  const addToMessage = (path: string) =>
    window.dispatchEvent(
      new CustomEvent("nb-composer-insert", { detail: { text: `\`${path.slice(root.length).replace(/^[\\/]/, "")}\` `, append: true } }),
    );

  /** Up and down walk the rows. Left and right close and open a folder. */
  const onKeyDown = (e: React.KeyboardEvent) => {
    const rows = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>("[data-file-row]") ?? []);
    const at = rows.indexOf(document.activeElement as HTMLButtonElement);
    const expanded = rows[at]?.getAttribute("aria-expanded");
    if (e.key === "ArrowDown") rows[Math.min(at + 1, rows.length - 1)]?.focus();
    else if (e.key === "ArrowUp") rows[Math.max(at - 1, 0)]?.focus();
    else if (at < 0) return;
    else if (e.key === "ArrowRight" && expanded === "false") rows[at].click();
    else if (e.key === "ArrowLeft" && expanded === "true") rows[at].click();
    else return;
    e.preventDefault();
  };

  const fileRow = (name: string, path: string, depth: number, folder = "") => (
    <div key={path} className="group/file flex items-center rounded-lg hover:bg-[var(--surface-hover)]">
      <button
        type="button"
        data-file-row={path}
        title={path}
        onClick={() => openFile(root, { path })}
        style={{ paddingLeft: 8 + depth * 14 }}
        className="flex h-7 min-w-0 flex-1 items-center gap-1.5 rounded-lg pr-1 text-left"
      >
        {depth > 0 && <span className="w-3 shrink-0" />}
        <FileText className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <span className={folder ? "max-w-full shrink-0 truncate" : "truncate"}>{name}</span>
        {folder && <span className="min-w-0 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{folder}</span>}
      </button>
      <Tooltip label="Add to message" side="left">
        <button
          type="button"
          aria-label={`Add ${name} to your message`}
          onClick={() => addToMessage(path)}
          className="nb-tool-btn opacity-0 focus-visible:opacity-100 group-hover/file:opacity-100 touch:opacity-100"
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
    </div>
  );

  const folderRows = (path: string, depth: number): React.ReactNode => {
    const folder = folders[path];
    const note = (text: string) => (
      <p style={{ paddingLeft: 26 + depth * 14 }} className="py-1 pr-2 text-[11.5px] text-[var(--fg-subtle)]">
        {text}
      </p>
    );
    if (!folder) return note("Reading…");
    if ("error" in folder) return note(folder.error);
    if (folder.dirs.length + folder.file_count === 0) return note("This folder is empty.");
    return (
      <>
        {folder.dirs.map((dir) => (
          <div key={dir.path}>
            <button
              type="button"
              data-file-row={dir.path}
              aria-expanded={open.has(dir.path)}
              title={dir.path}
              onClick={() => toggle(dir.path)}
              style={{ paddingLeft: 8 + depth * 14 }}
              className="flex h-7 w-full items-center gap-1.5 rounded-lg pr-2 text-left hover:bg-[var(--surface-hover)]"
            >
              <ChevronRight
                className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform ${open.has(dir.path) ? "rotate-90" : ""}`}
              />
              <Folder className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
              <span className="truncate">{dir.name}</span>
            </button>
            {open.has(dir.path) && folderRows(dir.path, depth + 1)}
          </div>
        ))}
        {folder.files.map((file) => fileRow(file.name, file.path, depth))}
        {folder.file_count > folder.files.length &&
          note(`${(folder.file_count - folder.files.length).toLocaleString()} more files. Search to find one.`)}
      </>
    );
  };

  const results = () => {
    if (!hits) return <Note>Searching…</Note>;
    if ("error" in hits) return <Note alert>Could not search: {hits.error}</Note>;
    if (hits.files.length === 0) return <Note>No file here matches “{wanted}”.</Note>;
    return (
      <>
        {hits.files.map((file) => fileRow(file.name, file.abs_path, 0, file.dir))}
        {hits.total > hits.files.length && (
          <Note>
            Showing the best {hits.files.length} of {hits.total.toLocaleString()} matches.
          </Note>
        )}
      </>
    );
  };

  const top = folders[root];
  return (
    <div
      data-files-panel="true"
      data-nb-loading={subView === "files" && !top ? "true" : undefined}
      onKeyDown={subView === "files" ? onKeyDown : undefined}
      className="flex h-full flex-col overflow-hidden text-[12px] text-[var(--fg)]"
    >
      <div className="flex shrink-0 items-center gap-1 border-b border-[var(--border)]/70 px-3 py-2">
        <div role="group" aria-label="Show" className="nb-segmented-glass inline-flex gap-0.5 rounded-[9px] p-0.5 text-[11.5px]">
          {([["files", "Files"], ["codemap", "Map"], ["problems", "Problems"]] as const).map(([view, label]) => (
            <button
              key={view}
              type="button"
              data-files-subtab={view}
              aria-pressed={subView === view}
              onClick={() => setSubView(view)}
              className={`inline-flex items-center gap-1 rounded-[7px] px-2 py-1 font-medium transition-colors touch:min-h-11 ${
                subView === view ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
              }`}
            >
              {label}
              {view === "problems" && errors > 0 && (
                <span data-files-errors={errors} className="rounded-full bg-[var(--danger)]/15 px-1.5 text-[10px] tabular-nums text-[var(--danger)]">{errors}</span>
              )}
            </button>
          ))}
        </div>
      </div>

      {subView === "codemap" ? (
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          <CodemapView
            projectId={projectId}
            threadId={threadId}
            onOpenFile={(path, line) => openFile(root, { path, from: line, focus: Boolean(line) })}
          />
        </div>
      ) : subView === "problems" ? (
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          <ProblemsList
            projectId={projectId}
            threadId={threadId}
            problems={problems}
            onOpenFile={(path, line) => openFile(root, { path, from: line, focus: true })}
          />
        </div>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          <div className="mb-2 flex items-center gap-1">
            <label className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)]">
              <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && hits && "files" in hits && hits.files[0]) openFile(root, { path: hits.files[0].abs_path });
                  if (e.key !== "Escape" || !query) return;
                  e.preventDefault();
                  e.stopPropagation();
                  setQuery("");
                }}
                placeholder="Find a file"
                aria-label="Find a file"
                spellCheck={false}
                autoCapitalize="off"
                className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
              />
            </label>
            <Tooltip label="Refresh" side="bottom">
              <button type="button" onClick={refresh} className="nb-tool-btn">
                <RefreshCw className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          </div>
          <div ref={listRef}>
            {wanted ? (
              results()
            ) : top && "error" in top ? (
              <Note alert>{top.error}</Note>
            ) : (
              folderRows(root, 0)
            )}
          </div>
        </div>
      )}
    </div>
  );
}

function Note({ alert, children }: { alert?: boolean; children: React.ReactNode }) {
  return (
    <p role={alert ? "alert" : "status"} className={`px-2 py-2 ${alert ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"}`}>
      {children}
    </p>
  );
}
