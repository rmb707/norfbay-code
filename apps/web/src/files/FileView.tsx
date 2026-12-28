import { Suspense, lazy, useEffect, useRef, useState } from "react";
import {
  AlertCircle, AlertTriangle, ArrowLeft, Code2, Copy, Eye, GripVertical, Hash, Maximize2, MessageSquarePlus, Minimize2, MoreHorizontal, PanelRight, Search, WrapText, X,
} from "lucide-react";
import { api, errorText } from "../api";
import { copyText } from "../components/CopyButton";
import { ProblemsList } from "../components/ProblemsList";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import { isOnThisComputer } from "../daemonTransport";
import { useKeysAround } from "../hooks/useKeysAround";
import { useComments } from "../review/comments";
import { KEYS, keysHere, MAC } from "../shortcuts";
import type { LspDiagnostic } from "./codeApi";
import { choose, currentText, edit, save, saveAsUtf8, useDocument, type FileDocument } from "./documents";
import { useMediaDragOut } from "./dragOut";
import type { EditorHandle } from "./CodeEditor";
import type { OpenedFile, Place } from "./fileApi";
import { FileItems, type Notify } from "./FileItems";
import { OpenInEditor } from "./OpenInEditor";
import { openFile, relativePath, type FileTarget } from "./openFiles";
import { Archive, Message, OpenOutside, PdfPages, Picture, Player, Prose, Table, WebPage, sizeLabel } from "./previews";
import { clamp, stepped, usePinch, useTextZoom, useZoomKeys, type Where } from "./zoom";
import { useProblems } from "./useProblems";
import { ZoomSteps } from "./ZoomSteps";

const CodeEditor = lazy(() => import("./CodeEditor"));
const CompareTexts = lazy(() => import("./CompareTexts"));
const WordPages = lazy(() => import("./WordPages"));

const VIEWS_KEY = "nb-file-views";
const WRAP_KEY = "nb-file-wrap";
/** Kinds of text that can also be shown as what they describe, and whether they open that way. */
const SHOWN: Record<string, { label: string; first: boolean }> = {
  md: { label: "Read", first: true },
  markdown: { label: "Read", first: true },
  csv: { label: "Table", first: true },
  tsv: { label: "Table", first: true },
  svg: { label: "Picture", first: true },
  html: { label: "Page", first: false },
  htm: { label: "Page", first: false },
};
const WORD = /^(?:docx|docm|dotx)$/;
const PROSE = /^(?:md|markdown|mdx|txt|log|)$/;

function chosenViews(): Record<string, boolean> {
  try {
    return JSON.parse(localStorage.getItem(VIEWS_KEY) ?? "{}") ?? {};
  } catch {
    return {};
  }
}

const NO_PROBLEMS: LspDiagnostic[] = [];

/** One file: to read, look at or change. What is typed saves itself. */
export function FileView({ place, path, goTo, draft, from, where, onFullWindow, onSidePanel, onBack, onClose, onNotify }: {
  place: Place;
  path: string;
  goTo?: FileTarget;
  /** The message that comments on the file go out with. */
  draft: string;
  /** The window whose message box "Add to message" means. */
  from?: Window;
  where: Where;
  /** From the side panel to the whole window and back. */
  onFullWindow?: () => void;
  /** From the large window to the side panel. */
  onSidePanel?: () => void;
  /** Back to the list of files. */
  onBack?: () => void;
  onClose: () => void;
  onNotify: Notify;
}) {
  const { doc, error, key, retry } = useDocument(place, path);
  const [views, setViews] = useState(chosenViews);
  const [wrap, setWrap] = useState(() => localStorage.getItem(WRAP_KEY));
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [comparing, setComparing] = useState(false);
  const [narrow, setNarrow] = useState(true);
  const [showProblems, setShowProblems] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const editor = useRef<EditorHandle>(null);
  const comments = useComments(draft);

  const name = path.split(/[/\\]/).pop() || path;
  const ext = name.split(".").pop()!.toLowerCase();
  const file = doc?.file;
  const filePath = file?.path ?? path;
  const canDragTitle = file?.kind !== "folder" && Boolean(filePath);
  const titleDrag = useMediaDragOut({
    path: filePath,
    enabled: canDragTitle,
    onError: (err) => onNotify(`Could not drag ${name}: ${errorText(err)}`, { tone: "danger" }),
  });
  const shownAs = file?.content != null ? SHOWN[ext] : undefined;
  // A link to a line is about the text.
  const [lineAsked, setLineAsked] = useState(Boolean(goTo?.from));
  useEffect(() => setLineAsked(Boolean(goTo?.from)), [goTo]);
  const preview = Boolean(shownAs && !lineAsked && (views[ext] ?? shownAs.first));
  const inEditor = Boolean(doc && file?.content != null && !preview);
  const wrapped = wrap === null ? narrow || PROSE.test(name.includes(".") ? ext : "") : wrap === "on";
  const relative = file?.rel_path ?? relativePath(place.root, path);
  const conflict = doc?.state === "conflict";
  // Pictures come closer by themselves.
  const isWord = file?.kind === "binary" && WORD.test(ext);
  const text = inEditor || isWord || (preview && ext !== "svg");
  const isPdf = file?.kind === "pdf";
  const ofText = useTextZoom(where);
  const { scale } = ofText;
  const [pages, setPages] = useState(1);
  useEffect(() => setPages(1), [path]);
  const zoom = isPdf ? pages : ofText.zoom;
  const step = isPdf ? (by: 1 | -1 | 0) => setPages((now) => (by ? clamp(stepped(now, by), 0.6, 4) : 1)) : ofText.step;
  usePinch(content, (factor) => (isPdf ? setPages((now) => clamp(now * factor, 0.6, 4)) : text && ofText.by(factor)));
  useZoomKeys(root, step, { on: text || isPdf });

  useEffect(() => {
    const watch = new ResizeObserver(([entry]) => setNarrow(entry.contentRect.width < 520));
    watch.observe(root.current!);
    return () => watch.disconnect();
  }, []);
  // The row that opened the file is gone, so the keyboard goes on from here. Typing starts only in the text.
  useEffect(() => {
    if (!goTo?.focus && !root.current!.contains(document.activeElement) && document.activeElement === document.body) root.current!.focus({ preventScroll: true });
  }, [path]);
  useEffect(() => setComparing(false), [conflict]);

  // Another look at the file after it was saved or changed on disk.
  const problems = useProblems(place.projectId, place.threadId, relative, inEditor, doc?.file.version);
  const fileDiagnostics = problems.found?.diagnostics ?? NO_PROBLEMS;
  const fileErrors = problems.found?.error_count ?? 0;

  const openOutside = async () => {
    try {
      const { revealed } = await api.openPath(file?.path ?? path);
      onNotify(revealed ? `Showing ${name} in its folder` : `Opened ${name}`);
    } catch (err) {
      onNotify(`Could not open ${name}: ${errorText(err)}`, { tone: "danger" });
    }
  };
  const copy = async (words: string, what: string) => {
    const ok = await copyText(words);
    onNotify(ok ? `Copied ${what}` : "This browser did not allow copying.", ok ? undefined : { tone: "danger" });
  };
  const [finding, setFinding] = useState(false);
  // A preview has no search of its own, so its text opens with one.
  const find = () => {
    if (!preview) return editor.current?.find();
    setFinding(true);
    setLineAsked(true);
  };
  useKeysAround(root, (e) => {
    if (e.key.toLowerCase() !== "f" || !(MAC ? e.metaKey : e.ctrlKey) || e.shiftKey || e.altKey || e.defaultPrevented || !(inEditor || preview)) return;
    e.preventDefault();
    e.stopPropagation();
    find();
  });
  const showAs = (asPreview: boolean) => {
    setFinding(false);
    setLineAsked(false);
    const next = { ...views, [ext]: asPreview };
    localStorage.setItem(VIEWS_KEY, JSON.stringify(next));
    setViews(next);
  };

  return (
    <div ref={root} tabIndex={-1} data-file-view={path} data-nb-loading={doc || error ? undefined : "true"} className="flex h-full min-h-0 flex-col text-[12px] text-[var(--fg)] focus:outline-none">
      <div className="flex h-10 shrink-0 items-center gap-0.5 border-b border-[var(--border)] px-1.5 touch:h-12">
        {onBack && (
          <Tooltip label="All files" side="bottom">
            <button type="button" data-file-back="true" onClick={onBack} className="nb-tool-btn">
              <ArrowLeft className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        )}
        <div
          {...(canDragTitle ? titleDrag.dragProps : {})}
          data-drag-file={canDragTitle ? filePath : undefined}
          data-dragging={titleDrag.dragging ? "true" : undefined}
          className={`flex min-w-0 flex-1 items-center gap-1 rounded-md px-1 py-0.5 transition ${
            canDragTitle ? "cursor-grab hover:bg-[var(--surface-hover)] active:cursor-grabbing" : ""
          } ${titleDrag.dragging ? "bg-[var(--accent-soft)] text-[var(--accent)]" : ""}`}
          title={canDragTitle ? `${filePath} — drag into Discord, Mail, a post, or Finder` : filePath}
        >
          {canDragTitle && <GripVertical aria-hidden className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />}
          <h2 className="max-w-full shrink-0 truncate font-medium">{name}</h2>
          <span className="min-w-0 truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">{relative.slice(0, -name.length).replace(/[/\\]$/, "")}</span>
        </div>
        {doc && <SaveNote doc={doc} />}
        {inEditor && fileDiagnostics.length > 0 && (
          <Tooltip label={showProblems ? "Hide problems" : "Show problems in this file"} side="bottom">
            <button
              type="button"
              data-file-problems="true"
              aria-label={fileErrors > 0 ? `Errors in this file: ${fileErrors}` : `Warnings in this file: ${fileDiagnostics.length}`}
              aria-pressed={showProblems}
              onClick={() => setShowProblems((v) => !v)}
              className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-1.5 text-[11px] font-medium tabular-nums transition-colors ${
                fileErrors > 0
                  ? "border-[var(--danger)]/40 bg-[var(--danger)]/10 text-[var(--danger)]"
                  : "border-[var(--warning)]/40 bg-[var(--warning)]/10 text-[var(--warning)]"
              }`}
            >
              {fileErrors > 0 ? <AlertCircle className="h-3 w-3" /> : <AlertTriangle className="h-3 w-3" />}
              {fileErrors > 0 ? fileErrors : fileDiagnostics.length}
            </button>
          </Tooltip>
        )}
        {shownAs && (
          <Tooltip label={preview ? "Show the text" : `Show as ${shownAs.label.toLowerCase()}`} side="bottom">
            <button type="button" data-file-preview={preview ? "on" : "off"} onClick={() => showAs(!preview)} className="nb-tool-btn">
              {preview ? <Code2 className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
              {!narrow && (preview ? "Text" : shownAs.label)}
            </button>
          </Tooltip>
        )}
        {(text || isPdf) && !narrow && <ZoomSteps label={`${Math.round(zoom * 100)}%`} usual="Usual size" onStep={step} />}
        {file?.content != null && file.rel_path && isOnThisComputer() && <OpenInEditor place={place} path={file.rel_path} line={goTo?.from} onNotify={onNotify} />}
        {onFullWindow && (
          <Tooltip label={where === "window" ? "Back to the side panel" : "Full window"} side="bottom">
            <button type="button" data-file-full-window="true" aria-pressed={where === "window"} onClick={onFullWindow} className="nb-tool-btn">
              {where === "window" ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
            </button>
          </Tooltip>
        )}
        {onSidePanel && (
          <Tooltip label="Open in the side panel" side="bottom">
            <button type="button" data-file-side-panel="true" onClick={onSidePanel} className="nb-tool-btn">
              <PanelRight className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        )}
        <Tooltip label="More" side="bottom" disabled={menu !== null}>
          <button
            type="button"
            data-file-menu="true"
            aria-haspopup="menu"
            aria-expanded={menu !== null}
            onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })}
            className="nb-tool-btn"
          >
            <MoreHorizontal className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
        {!onBack && (
          <Tooltip label="Close" side="bottom">
            <button type="button" data-file-close="true" onClick={onClose} className="nb-tool-btn">
              <X className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
        )}
      </div>
      {menu && (
        <RowMenu anchor={menu} label={`Actions for ${name}`} onClose={() => setMenu(null)} className="w-64">
          {inEditor && (
            <>
              <MenuItem icon={Search} shortcut={KEYS.find} onSelect={find}>
                {file?.read_only ? "Find" : "Find and replace"}
              </MenuItem>
              <MenuItem icon={Hash} shortcut={keysHere("⌘⌥G")} onSelect={() => editor.current?.goToLine()}>Go to line</MenuItem>
              <MenuItem icon={MessageSquarePlus} shortcut={keysHere("⌘⌥M")} onSelect={() => editor.current?.comment()}>Comment on this line</MenuItem>
              <MenuItem
                icon={WrapText}
                checked={wrapped}
                onSelect={() => {
                  localStorage.setItem(WRAP_KEY, wrapped ? "off" : "on");
                  setWrap(wrapped ? "off" : "on");
                }}
              >
                Wrap long lines
              </MenuItem>
              <MenuDivider />
            </>
          )}
          {file?.content != null && (
            <MenuItem icon={Copy} onSelect={() => void copy(currentText(key), file.truncated ? "this part" : "the text")}>{file.truncated ? "Copy this part" : "Copy text"}</MenuItem>
          )}
          <FileItems path={file?.path ?? path} relative={relative} from={from} onNotify={onNotify} />
          {onBack && <MenuItem icon={X} onSelect={onClose}>Close file</MenuItem>}
        </RowMenu>
      )}

      {doc && <Attention doc={doc} docKey={key} comparing={comparing} onCompare={() => setComparing(!comparing)} onClose={onClose} />}

      <div ref={content} className="min-h-0 flex-1">
        {error ? (
          <Message alert title={error}>
            <button type="button" onClick={retry} className="mt-1 h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 font-medium hover:bg-[var(--surface-hover)] touch:h-11">
              Try again
            </button>
          </Message>
        ) : !doc || !file ? (
          <Message title={`Opening ${name}…`} />
        ) : comparing && doc.other ? (
          <Suspense fallback={<Message title="Comparing…" />}>
            <CompareTexts name={name} theirs={doc.other.text} mine={currentText(key)} />
          </Suspense>
        ) : preview ? (
          ext === "svg" ? (
            <Picture file={file} onOpen={() => void openOutside()} />
          ) : ext === "csv" || ext === "tsv" ? (
            <Table text={currentText(key)} ext={ext} scale={scale} />
          ) : ext === "html" || ext === "htm" ? (
            <WebPage place={place} file={file} text={currentText(key)} scale={scale} />
          ) : (
            <Prose file={file} text={currentText(key)} scale={scale} />
          )
        ) : inEditor ? (
          <Suspense fallback={<Message title={`Opening ${name}…`} />}>
            <CodeEditor
              ref={editor}
              docKey={key}
              name={name}
              path={relative}
              revision={doc.revision}
              undoable={doc.undoable}
              locked={file.read_only !== null}
              wrap={wrapped}
              scale={scale}
              goTo={goTo}
              findFirst={finding}
              draft={draft}
              comments={comments.filter((comment) => comment.path === relative && comment.side === "new")}
              diagnostics={fileDiagnostics}
              onEdit={(read) => edit(key, read)}
            />
          </Suspense>
        ) : isWord ? (
          <Suspense fallback={<Message title={`Opening ${name}…`} />}>
            <WordPages file={file} scale={scale} onOpen={() => void openOutside()} />
          </Suspense>
        ) : (
          <Other file={file} zoom={zoom} onOpen={() => void openOutside()} />
        )}
      </div>
      {inEditor && showProblems && fileDiagnostics.length > 0 && (
        <div className="max-h-48 shrink-0 overflow-y-auto border-t border-[var(--border)] bg-[var(--surface)] p-2">
          <ProblemsList
            projectId={place.projectId}
            threadId={place.threadId}
            problems={problems}
            ofFile
            onOpenFile={(targetPath, line) => openFile(place.root, { path: targetPath, from: line, focus: true })}
          />
        </div>
      )}
    </div>
  );
}

function Other({ file, zoom, onOpen }: { file: OpenedFile; zoom: number; onOpen: () => void }) {
  if (file.kind === "image") return <Picture file={file} onOpen={onOpen} />;
  if (file.kind === "video" || file.kind === "audio") return <Player file={file} onOpen={onOpen} />;
  if (file.kind === "pdf") return <PdfPages file={file} zoom={zoom} />;
  if (file.kind === "archive") return <Archive file={file} />;
  return (
    <Message title={file.kind === "folder" ? "This is a folder." : "This file isn’t text, so there is nothing to read here."}>
      {file.kind !== "folder" && <p className="tabular-nums">{sizeLabel(file.size_bytes)}</p>}
      <OpenOutside onOpen={onOpen} />
    </Message>
  );
}

/** Whether the file has what is on screen. Quiet as long as it does. */
function SaveNote({ doc }: { doc: FileDocument }) {
  const [saved, setSaved] = useState(false);
  const before = useRef(doc.state);
  useEffect(() => {
    const done = before.current === "saving" && doc.state === "saved";
    before.current = doc.state;
    setSaved(done);
    if (!done) return;
    const timer = window.setTimeout(() => setSaved(false), 2000);
    return () => window.clearTimeout(timer);
  }, [doc.state]);
  const text =
    doc.state === "failed" ? "Not saved"
    : doc.state === "unsaved" || doc.state === "saving" ? "Saving…"
    : saved ? "Saved"
    : doc.file.read_only ? "Read only"
    : "";
  return (
    <span
      role="status"
      data-file-state={doc.state}
      title={doc.file.read_only ?? undefined}
      className={`shrink-0 px-1 text-[11px] ${doc.state === "failed" ? "font-medium text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`}
    >
      {text}
    </span>
  );
}

const CHOICE = "h-7 shrink-0 rounded-md px-2.5 font-medium touch:h-11";

/** What needs a decision before the file can be saved, or keeps it from being changed. */
function Attention({ doc, docKey, comparing, onCompare, onClose }: {
  doc: FileDocument;
  docKey: string;
  comparing: boolean;
  onCompare: () => void;
  onClose: () => void;
}) {
  const plain = `${CHOICE} border border-[var(--border-strong)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]`;
  const primary = `${CHOICE} bg-[var(--accent)] text-[var(--accent-fg)]`;
  if (doc.state === "conflict") {
    return (
      <div role="alert" data-file-conflict="true" className="shrink-0 space-y-2 border-b border-[var(--warning)]/35 bg-[var(--warning)]/10 px-3 py-2.5">
        <p>
          {doc.other
            ? "Someone else changed this file while you were editing it. Both versions are kept until you choose one."
            : "This file was deleted while it was open here."}
        </p>
        <div className="flex flex-wrap gap-1.5">
          <button type="button" data-file-keep="mine" onClick={() => choose(docKey, "mine")} className={primary}>
            {doc.other ? "Keep mine" : "Put it back"}
          </button>
          {doc.other ? (
            <>
              <button type="button" data-file-keep="other" onClick={() => choose(docKey, "other")} className={plain}>
                Use the other version
              </button>
              <button type="button" aria-pressed={comparing} onClick={onCompare} className={plain}>
                {comparing ? "Back to my text" : "Compare"}
              </button>
            </>
          ) : (
            <button
              type="button"
              data-file-keep="none"
              onClick={() => {
                choose(docKey, "other");
                onClose();
              }}
              className={plain}
            >
              Leave it deleted
            </button>
          )}
        </div>
      </div>
    );
  }
  if (doc.state === "failed") {
    return (
      <div role="alert" data-file-failed="true" className="flex shrink-0 flex-wrap items-center gap-2 border-b border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2">
        <p className="min-w-0 flex-1 basis-52 [overflow-wrap:anywhere]">{doc.problem}</p>
        <button type="button" onClick={() => (doc.needsUtf8 ? saveAsUtf8(docKey) : void save(docKey))} className={plain}>
          {doc.needsUtf8 ? "Save as UTF-8" : "Try again"}
        </button>
      </div>
    );
  }
  if (doc.file.truncated) {
    return (
      <p className="shrink-0 border-b border-[var(--border)] bg-[var(--surface)] px-3 py-2 tabular-nums text-[var(--fg-muted)]">
        This file is {sizeLabel(doc.file.size_bytes)}. Only its start is shown, and it can’t be changed here.
      </p>
    );
  }
  return null;
}
