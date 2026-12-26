import { memo, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import { Check, ExternalLink, Minus, Plus, RotateCcw } from "lucide-react";
import { partOfPatch } from "../changes/changes";
import { hunkKeys } from "../changes/hunkReview";
import { Nearby } from "../changes/Nearby";
import { CommentCard, NewComment } from "../review/CommentCard";
import { linesLabel, placeOf, type CommentActions, type ReviewComment } from "../review/comments";
import type { DiffFileEntry, DiffHunk } from "../types";
import { HighlightedCode } from "./MarkdownView";
import { OpenLine } from "./openLine";

/** Rows that are drawn together. */
const ROWS_AT_ONCE = 50;
const ROW_HEIGHT = 17.6;
const HEADER_HEIGHT = 29;
/** A minified file is one line of a megabyte. */
const LONGEST_LINE = 2000;

const LANGUAGES: Record<string, string> = {
  ts: "ts", tsx: "tsx", js: "js", jsx: "jsx", mjs: "js", cjs: "js", rs: "rs", py: "py", go: "go", rb: "rb",
  css: "css", scss: "css", html: "html", json: "json", toml: "toml", yml: "yaml", yaml: "yaml", sh: "sh",
  zsh: "zsh", sql: "sql", swift: "swift", kt: "kt", java: "java", c: "c", h: "c", cpp: "cpp",
};

export interface PatchLine {
  kind: "add" | "del" | "ctx" | "hunk" | "marker" | "note";
  oldLine: number | null;
  newLine: number | null;
  body: string;
  /** The changed part of `body`, when only some of the line changed. */
  changed?: [number, number];
}

/** Reads `git diff` text, including the combined form git uses for conflicts. */
export function parsePatch(patch: string): PatchLine[] {
  const out: PatchLine[] = [];
  let oldLine = 0;
  let newLine = 0;
  let marks = 0; // Columns of + and - before the text. Nothing before the first @@ is part of the file.
  for (const raw of patch.split("\n")) {
    const hunk = /^(@@+) (?:-(\d+)(?:,\d+)? )+\+(\d+)(?:,\d+)? @@/.exec(raw);
    if (hunk) {
      marks = hunk[1].length - 1;
      oldLine = Number(hunk[2]);
      newLine = Number(hunk[3]);
      out.push({ kind: "hunk", oldLine, newLine, body: raw });
      continue;
    }
    if (marks === 0 || !/^[ +\-\\]/.test(raw)) continue;
    const mark = raw.slice(0, marks);
    const body = raw.slice(marks);
    if (raw.startsWith("\\")) {
      out.push({ kind: "note", oldLine: null, newLine: null, body: "No line break at the end of the file" });
    } else if (mark.includes("-")) {
      out.push({ kind: "del", oldLine: oldLine++, newLine: null, body });
    } else if (marks > 1 && /^(<{7}|={7}|>{7}|\|{7})/.test(body)) {
      out.push({ kind: "marker", oldLine: null, newLine: newLine++, body });
    } else if (mark.includes("+")) {
      out.push({ kind: "add", oldLine: null, newLine: newLine++, body });
    } else {
      out.push({ kind: "ctx", oldLine: oldLine++, newLine: newLine++, body });
    }
  }
  return markChangedParts(out);
}

/** Where a removed line and the added line that replaced it differ. */
function changedPart(before: string, after: string): { before: [number, number]; after: [number, number] } | null {
  const shorter = Math.min(before.length, after.length);
  let start = 0;
  while (start < shorter && before[start] === after[start]) start++;
  let end = 0;
  while (end < shorter - start && before[before.length - 1 - end] === after[after.length - 1 - end]) end++;
  // Lines with little in common are new lines, not edits: marking most of them says nothing.
  if (start + end < Math.max(before.length, after.length) * 0.4) return null;
  return { before: [start, before.length - end], after: [start, after.length - end] };
}

function markChangedParts(lines: PatchLine[]): PatchLine[] {
  for (let i = 0; i < lines.length; ) {
    const removed = runOf(lines, i, "del");
    const added = runOf(lines, i + removed, "add");
    if (removed === added) {
      for (let n = 0; n < removed; n++) {
        const part = changedPart(lines[i + n].body, lines[i + removed + n].body);
        if (part) {
          lines[i + n].changed = part.before;
          lines[i + removed + n].changed = part.after;
        }
      }
    }
    i += Math.max(1, removed + added);
  }
  return lines;
}

function runOf(lines: PatchLine[], from: number, kind: PatchLine["kind"]): number {
  let to = from;
  while (lines[to]?.kind === kind) to++;
  return to - from;
}

/** One line across the page, by the places of its lines in the section. Two when removed lines stand next to what replaced them. */
type Row = (number | null)[];

function rowsOf(lines: PatchLine[], split: boolean): Row[] {
  if (!split) return lines.map((_, at) => [at]);
  const rows: Row[] = [];
  for (let i = 0; i < lines.length; ) {
    const removed = runOf(lines, i, "del");
    const added = runOf(lines, i + removed, "add");
    for (let n = 0; n < Math.max(removed, added); n++) {
      rows.push([n < removed ? i + n : null, n < added ? i + removed + n : null]);
    }
    i += removed + added;
    if (removed + added === 0) {
      rows.push([i, i]);
      i++;
    }
  }
  return rows;
}

/** A block of changes with what is around it. */
export interface Section {
  /** Null when it can't be staged on its own. */
  hunk: DiffHunk | null;
  header: PatchLine;
  lines: PatchLine[];
}

export function sectionsOf(file: DiffFileEntry): Section[] {
  const parts = file.hunks?.length
    ? file.hunks.map((hunk) => ({ hunk, lines: parsePatch(hunk.patch_text) }))
    : splitAtHunks(parsePatch(file.patch)).map((lines) => ({ hunk: null, lines }));
  return parts.map(({ hunk, lines }) => ({ hunk, header: lines[0], lines: lines.slice(1) })).filter((part) => part.header);
}

export interface HunkActions {
  stage: (file: DiffFileEntry, hunk: DiffHunk) => void;
  discard: (file: DiffFileEntry, hunk: DiffHunk) => void;
  /** Marks a part as reviewed, or no longer. */
  keep: (key: string) => void;
}

/** Where in the file a line is: the old and the new version count on their own. */
const spotOf = (line: PatchLine) => (line.kind === "del" ? `old:${line.oldLine}` : `new:${line.newLine}`);

/** Sorts comments to the lines they are about. */
function placeComments(sections: Section[], comments: ReviewComment[]) {
  const below = new Map<string, ReviewComment[]>();
  const marked = new Set<string>();
  const loose: ReviewComment[] = [];
  if (comments.length === 0) return { below, marked, loose };
  const known = new Map<string, { body: string; section: number }>();
  const last = { new: 0, old: 0 };
  sections.forEach(({ lines }, section) => {
    for (const line of lines) {
      known.set(spotOf(line), { body: line.body, section });
      last.new = Math.max(last.new, line.newLine ?? 0);
      last.old = Math.max(last.old, line.oldLine ?? 0);
    }
  });
  for (const comment of comments) {
    const { side } = comment;
    const { from, to } = placeOf(comment, { length: last[side], at: (line) => known.get(`${side}:${line}`)?.body ?? "" });
    const at = known.get(`${side}:${to}`);
    if (!at) {
      loose.push(comment);
      continue;
    }
    // The same line can be in a staged and in an unstaged block.
    const key = (line: number) => `${at.section}:${side}:${line}`;
    for (let line = from; line <= to; line++) marked.add(key(line));
    below.set(key(to), [...(below.get(key(to)) ?? []), comment]);
  }
  return { below, marked, loose };
}

/** The lines someone chose, by their places in one section. */
interface Picked {
  section: number;
  /** The column they are in, when there are two. */
  column: number;
  from: number;
  to: number;
  writing: boolean;
}

/** Where the picked lines went when the file changed. Null when they are gone, or could be several. */
function follow(picked: Picked, before: Section[], after: Section[]): Picked | null {
  const lines = before[picked.section].lines.slice(picked.from, picked.to + 1);
  const places = after.flatMap(({ lines: now }, section) =>
    now.flatMap((_, from) =>
      lines.every(({ kind, body }, n) => now[from + n]?.kind === kind && now[from + n].body === body) ? [{ ...picked, section, from, to: from + lines.length - 1 }] : [],
    ),
  );
  const still = places.find(({ section, from }) => spotOf(after[section].lines[from]) === spotOf(lines[0]));
  return still ?? (places.length === 1 ? places[0] : null);
}

/** What was picked, in the numbers of the version it is about. */
function describe(lines: PatchLine[], { column, from, to }: Picked, split: boolean) {
  const chosen = lines
    .slice(from, to + 1)
    .map((line, n) => ({ ...line, at: from + n }))
    .filter(({ kind }) => !split || (column === 0 ? kind === "del" : kind !== "del"));
  const old = chosen.every((line) => line.newLine === null);
  const about = chosen.filter((line) => (old ? line.oldLine : line.newLine) !== null);
  const number = (line: PatchLine) => (old ? line.oldLine! : line.newLine!);
  return {
    side: old ? ("old" as const) : ("new" as const),
    from: number(about[0]),
    to: number(about.at(-1)!),
    quote: about.map((line) => line.body.replace(/\r$/, "")).join("\n"),
    changed: chosen.filter((line) => line.kind === "add" || line.kind === "del").map((line) => line.at),
  };
}

export const LINE_TONE: Record<PatchLine["kind"], string> = {
  add: "bg-[color-mix(in_srgb,var(--success)_11%,transparent)]",
  del: "bg-[color-mix(in_srgb,var(--danger)_11%,transparent)]",
  marker: "bg-[color-mix(in_srgb,var(--warning)_18%,transparent)] font-semibold text-[var(--warning)]",
  ctx: "",
  hunk: "",
  note: "italic text-[var(--fg-subtle)]",
};
const SIGN: Partial<Record<PatchLine["kind"], string>> = { add: "+", del: "−" };

function LineText({ line, lang }: { line: PatchLine; lang: string }) {
  const code = (text: string) => (lang ? <HighlightedCode code={text} lang={lang} /> : text);
  // A line ending of Windows shows only where it is part of the change.
  const ending = line.body.endsWith("\r") && line.kind !== "ctx" ? "␍" : "";
  const body = line.body.endsWith("\r") ? line.body.slice(0, -1) : line.body;
  if (body.length > LONGEST_LINE) {
    return (
      <>
        {body.slice(0, LONGEST_LINE)}
        <span className="text-[var(--fg-subtle)]"> … {(body.length - LONGEST_LINE).toLocaleString()} more characters</span>
      </>
    );
  }
  if (!line.changed) return <>{code(body || " ")}{ending && <span className="text-[var(--fg-subtle)]">{ending}</span>}</>;
  const [from, to] = line.changed;
  return (
    <>
      {code(body.slice(0, from))}
      <span
        className={`rounded-[2px] ${line.kind === "add" ? "bg-[color-mix(in_srgb,var(--success)_28%,transparent)]" : "bg-[color-mix(in_srgb,var(--danger)_28%,transparent)]"}`}
      >
        {code(body.slice(from, to))}
        {ending}
      </span>
      {code(body.slice(to))}
    </>
  );
}

/** One changed file: its lines, comments between them, and what can be done with each part. */
export const DiffFileBody = memo(function DiffFileBody({
  file,
  split,
  comments,
  commentActions,
  hunkActions,
  busy,
  between,
  reviewedHunks,
  activeHunkKey,
  onFocusHunk,
}: {
  file: DiffFileEntry;
  split: boolean;
  comments: ReviewComment[];
  commentActions: CommentActions;
  /** Null when parts can't be staged on their own. */
  hunkActions: HunkActions | null;
  busy: boolean;
  /** What others wrote about a line, shown under it. */
  between?: (line: number, side: "new" | "old") => ReactNode;
  /** The parts that were kept, and the one the keys are about. */
  reviewedHunks?: ReadonlySet<string>;
  activeHunkKey?: string | null;
  onFocusHunk?: (key: string) => void;
}) {
  const openLine = useContext(OpenLine);
  const [picked, setPicked] = useState<Picked | null>(null);
  const [discarding, setDiscarding] = useState<number | null>(null);
  const typed = useRef("");
  const byMouse = useRef(false);
  const lang = LANGUAGES[file.path.split(".").pop()?.toLowerCase() ?? ""] ?? "";

  const sections = useMemo(() => sectionsOf(file), [file]);
  const chunks = useMemo(
    () =>
      sections.flatMap(({ lines }, section) => {
        const rows = rowsOf(lines, split);
        const parts = [];
        for (let at = 0; at === 0 || at < rows.length; at += ROWS_AT_ONCE) parts.push({ section, at, rows: rows.slice(at, at + ROWS_AT_ONCE) });
        return parts;
      }),
    [sections, split],
  );
  const { below, marked, loose } = useMemo(() => placeComments(sections, comments), [sections, comments]);

  // Both are places in the lines that were on screen, and a click must not reach other ones.
  const [seen, setSeen] = useState({ sections, split });
  if (seen.sections !== sections || seen.split !== split) {
    setSeen({ sections, split });
    setDiscarding(null);
    setPicked(picked && seen.split === split ? follow(picked, seen.sections, sections) : null);
  }

  /** Git gets a part back as text, which only works when every letter of it could be read. */
  const actionsFor = (hunk: DiffHunk | null) => (hunk?.patch_text.includes("\uFFFD") ? null : hunkActions);
  const keys = useMemo(() => hunkKeys(file.path, file.hunks ?? []), [file]);
  const hasBoth = sections.some((part) => part.hunk?.staged) && sections.some((part) => part.hunk && !part.hunk.staged);

  if (file.binary) return <Note>This is not a text file, so there are no lines to show.</Note>;
  if (!sections.some((part) => part.lines.length > 0)) {
    return <Note>{file.truncated ? "This change is too large to show here. Open the file to read it." : emptyReason(file)}</Note>;
  }

  const pick = (section: number, column: number, line: number, extend: boolean) =>
    setPicked((was) => {
      if (was?.section !== section || was.column !== column) return { section, column, from: line, to: line, writing: true };
      if (extend) return { ...was, from: Math.min(was.from, line), to: Math.max(was.to, line), writing: true };
      return was.writing && was.from === line && was.to === line ? null : { ...was, from: line, to: line, writing: true };
    });

  /** From the line where the mouse went down to the one it is at. */
  const drag = (section: number, column: number, start: number) => {
    setPicked({ section, column, from: start, to: start, writing: false });
    const onMove = (e: PointerEvent) => {
      const over = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>("[data-diff-line]");
      const [inSection, inColumn, line] = over?.dataset.diffLine?.split(":").map(Number) ?? [];
      if (inSection === section && inColumn === column) setPicked({ section, column, from: Math.min(start, line), to: Math.max(start, line), writing: false });
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener(
      "pointerup",
      () => {
        window.removeEventListener("pointermove", onMove);
        setPicked((was) => was && { ...was, writing: true });
      },
      { once: true },
    );
  };

  /** Up and down go from line to line. With Shift they take the lines along. */
  const onLineKey = (e: React.KeyboardEvent<HTMLButtonElement>, section: number, column: number, line: number) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const all = Array.from(e.currentTarget.closest("[data-diff-lines]")!.querySelectorAll<HTMLButtonElement>("[data-diff-line-comment-btn]"));
    const next = all[all.indexOf(e.currentTarget) + (e.key === "ArrowDown" ? 1 : -1)];
    if (!next) return;
    e.preventDefault();
    next.focus();
    if (!e.shiftKey) return setPicked(null);
    const [inSection, inColumn, to] = next.closest<HTMLElement>("[data-diff-line]")!.dataset.diffLine!.split(":").map(Number);
    if (inSection !== section || inColumn !== column) return;
    setPicked((was) => {
      const anchor = was?.section === section && was.column === column ? (was.from === line ? was.to : was.from) : line;
      return { section, column, from: Math.min(anchor, to), to: Math.max(anchor, to), writing: false };
    });
  };

  const row = (section: number, column: number, at: number) => {
    const line = sections[section].lines[at];
    const both = !split;
    const onOldSide = line.kind === "del" || (!both && column === 0 && line.kind === "ctx");
    const number = onOldSide ? line.oldLine : line.newLine;
    const commentable = number !== null && line.kind !== "marker" && !(!both && column === 0 && line.kind === "ctx");
    const isPicked = picked?.section === section && picked.column === column && at >= picked.from && at <= picked.to;
    const press = (extend: boolean) => {
      // The arrow keys chose lines already.
      if (isPicked && !picked.writing) setPicked({ ...picked, writing: true });
      else pick(section, column, at, extend);
    };
    return (
      <div
        key={column}
        data-diff-line={`${section}:${column}:${at}`}
        className={`group/line relative flex min-w-0 pr-2 ${LINE_TONE[line.kind]} ${
          isPicked ? "bg-[var(--accent-soft)]!" : commentable && marked.has(`${section}:${spotOf(line)}`) ? "shadow-[inset_2px_0_var(--accent)]" : ""
        }`}
      >
        <span className="flex w-5 shrink-0 select-none items-start justify-center pt-[2px]">
          {commentable && (
            <button
              type="button"
              data-diff-line-comment-btn="true"
              aria-label={`Comment on ${file.path} line ${number}`}
              title="Comment on this line. Drag for several."
              tabIndex={at === 0 || isPicked ? 0 : -1}
              onPointerDown={(e) => {
                byMouse.current = e.pointerType === "mouse" && e.button === 0 && !e.shiftKey;
                if (!byMouse.current) return;
                e.preventDefault();
                if (picked?.writing && isPicked && picked.from === picked.to) setPicked(null);
                else drag(section, column, at);
              }}
              onClick={(e) => {
                if (e.detail > 0 && byMouse.current) return;
                // A finger can't drag, so the second line it taps ends the range.
                press(e.shiftKey || e.detail > 0);
              }}
              onKeyDown={(e) => onLineKey(e, section, column, at)}
              className={`nb-inline-target flex h-4 w-4 items-center justify-center rounded touch:after:absolute touch:after:inset-y-0 touch:after:left-0 touch:after:w-14 ${
                isPicked
                  ? "bg-[var(--accent)] text-[var(--accent-fg)]"
                  : "bg-[var(--accent)] text-[var(--accent-fg)] opacity-0 focus-visible:opacity-100 group-hover/line:opacity-100 touch:bg-transparent touch:text-[var(--fg-subtle)] touch:opacity-100"
              }`}
            >
              <Plus className="h-3 w-3" />
            </button>
          )}
        </span>
        {both && <LineNumber value={line.oldLine} />}
        <LineNumber value={both ? line.newLine : number} />
        <span aria-hidden="true" className={`w-4 shrink-0 select-none text-center ${line.kind === "add" ? "text-[var(--success)]" : "text-[var(--danger)]"}`}>
          {SIGN[line.kind]}
        </span>
        <span className="min-w-0 flex-1 whitespace-pre-wrap [overflow-wrap:anywhere] [tab-size:4]">
          {line.kind === "add" && <span className="sr-only">Added: </span>}
          {line.kind === "del" && <span className="sr-only">Removed: </span>}
          <span data-diff-code="true">
            <LineText line={line} lang={lang} />
          </span>
        </span>
        {openLine && !onOldSide && line.newLine !== null && (
          <button
            type="button"
            data-diff-line-open="true"
            aria-label={`Open ${file.path} at line ${line.newLine} in your editor`}
            title="Open in your editor"
            tabIndex={-1}
            onClick={() => openLine(file.path, line.newLine!)}
            className="ml-1 flex h-4 w-4 shrink-0 items-center justify-center rounded text-[var(--fg-subtle)] opacity-0 hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] group-hover/line:opacity-100"
          >
            <ExternalLink className="h-3 w-3" />
          </button>
        )}
      </div>
    );
  };

  /** Things to do with the picked lines besides commenting on them. */
  const lineActions = (hunk: DiffHunk | null, changed: number[]) => {
    // Some lines of a file that is new or gone are no change Git could take.
    const actions = actionsFor(hunk);
    if (!hunk || !actions || changed.length === 0 || /^(?:new|deleted) file mode/m.test(hunk.patch_text.split("\n@@")[0])) return null;
    const those = `${changed.length === 1 ? "this line" : "these lines"}`;
    const part = (reverse: boolean) => ({ ...hunk, patch_text: partOfPatch(hunk.patch_text, (line) => changed.includes(line), reverse) });
    const then = (work: () => void) => () => {
      setPicked(null);
      work();
    };
    return (
      <>
        <button type="button" data-diff-stage-lines="true" disabled={busy} onClick={then(() => actions.stage(file, part(hunk.staged)))} className="nb-tool-btn">
          {hunk.staged ? "Unstage" : "Stage"} {those}
        </button>
        {!hunk.staged && (
          <button type="button" data-diff-discard-lines="true" disabled={busy} onClick={then(() => actions.discard(file, part(true)))} className="nb-tool-btn">
            Discard {those}
          </button>
        )}
      </>
    );
  };

  /** Comments and the comment being written, under the line they are about. */
  const under = (section: number, column: number, at: number) => {
    const { hunk, lines } = sections[section];
    const here = split && column === 0 && lines[at].kind !== "del" ? undefined : below.get(`${section}:${spotOf(lines[at])}`);
    const writing = picked?.writing && picked.section === section && picked.column === column && picked.to === at ? picked : null;
    const [side, number] = spotOf(lines[at]).split(":");
    const said = split && column === 0 && lines[at].kind !== "del" ? undefined : between?.(Number(number), side as "new" | "old");
    if (!here && !said && !writing) return null;
    const about = writing && describe(lines, writing, split);
    return (
      <div key={`under${column}`}>
        {said && <div className="mx-2 my-1.5 font-sans text-[var(--fg)]">{said}</div>}
        {here?.map((comment) => <CommentCard key={comment.id} comment={comment} actions={commentActions} />)}
        {about && (
          <NewComment
            from={about.from}
            to={about.to}
            side={about.side}
            typed={typed}
            onCancel={() => setPicked(null)}
            onSave={(text) => {
              const { side, from, to, quote } = about;
              commentActions.add({ path: file.path, side, from, to, quote, text });
              setPicked(null);
            }}
          >
            {lineActions(hunk, about.changed)}
          </NewComment>
        )}
      </div>
    );
  };

  const sectionHeader = (section: number) => {
    const { hunk, header } = sections[section];
    const actions = actionsFor(hunk);
    const key = hunk && actions ? keys[section] : null;
    const isKept = key !== null && Boolean(reviewedHunks?.has(key));
    const isActive = key !== null && key === activeHunkKey;
    // All of a new file: the numbers beside the lines say the same.
    if (sections.length === 1 && header.body.startsWith("@@ -0,0 ") && !hunk?.staged && !(hunk && actions)) return <div className="border-t border-[var(--border)]" />;
    return (
      <div
        data-hunk-key={key ?? undefined}
        data-hunk-active={isActive ? "true" : undefined}
        data-hunk-kept={isKept ? "true" : undefined}
        onClick={() => {
          if (key) onFocusHunk?.(key);
        }}
        className={`flex min-h-7 flex-wrap items-center gap-x-2 gap-y-1 border-y border-[var(--border)] px-2 py-0.5 font-sans text-[11px] text-[var(--fg-subtle)] ${
          isActive ? "border-l-2 border-l-[var(--accent)] bg-[var(--accent-soft)]" : "bg-[var(--surface)]"
        }`}
      >
        {(hasBoth || hunk?.staged) && (
          <span className={hunk?.staged ? "font-medium text-[var(--success)]" : "font-medium"}>{hunk?.staged ? "Staged" : "Not staged"}</span>
        )}
        <span className="min-w-0 flex-1 truncate font-mono text-[10.5px]" title={header.body}>
          Line {header.newLine || header.oldLine}
          <span>{header.body.replace(/^@@+.*?@@+/, " ")}</span>
        </span>
        {hunk && actions && key && (
          <>
            <button
              type="button"
              data-hunk-keep="true"
              aria-pressed={isKept}
              title="Keep this part (y)"
              onClick={(e) => {
                e.stopPropagation();
                actions.keep(key);
              }}
              className={`nb-tool-btn ${isKept ? "bg-[color-mix(in_srgb,var(--success)_14%,transparent)] text-[var(--success)]" : ""}`}
            >
              <Check className="h-3 w-3" />
              {isKept ? "Kept" : "Keep"}
            </button>
            <button
              type="button"
              data-diff-stage-hunk={hunk.staged ? "unstage" : "stage"}
              disabled={busy}
              onClick={() => actions.stage(file, hunk)}
              className="nb-tool-btn"
            >
              {hunk.staged ? <Minus className="h-3 w-3" /> : <Plus className="h-3 w-3" />}
              {hunk.staged ? "Unstage part" : "Stage part"}
            </button>
            {discarding === section ? (
              <button
                type="button"
                autoFocus
                data-diff-discard-hunk="confirm"
                disabled={busy}
                onBlur={() => setDiscarding(null)}
                onKeyDown={(e) => {
                  if (e.key !== "Escape") return;
                  e.stopPropagation();
                  setDiscarding(null);
                }}
                onClick={() => actions.discard(file, hunk)}
                className="h-6 rounded-md bg-[var(--danger)] px-2 font-medium text-[var(--danger-fg)] touch:h-11"
              >
                Undo this part?
              </button>
            ) : (
              <button
                type="button"
                data-diff-discard-hunk="true"
                title="Undo this part (n)"
                disabled={busy}
                onClick={() => setDiscarding(section)}
                className="nb-tool-btn"
              >
                <RotateCcw className="h-3 w-3" />
                Undo part
              </button>
            )}
          </>
        )}
      </div>
    );
  };

  return (
    <div data-diff-lines="true" className="border-t border-[var(--border)] bg-[var(--code-bg)] font-mono text-[11px] leading-[1.6] text-[var(--fg)]">
      {chunks.map(({ section, at, rows }) => (
        <Nearby
          key={`${section}:${at}`}
          data-diff-chunk={`${section}:${rows[0]?.find((line) => line !== null) ?? 0}`}
          data-diff-hunk={at === 0 ? section : undefined}
          height={rows.length * ROW_HEIGHT + (at === 0 ? HEADER_HEIGHT : 0)}
        >
          {() => (
            <>
              {at === 0 && sectionHeader(section)}
              {rows.map((columns, n) => (
                <div key={n}>
                  {columns.length === 1 ? (
                    row(section, 0, columns[0]!)
                  ) : (
                    <div className="grid grid-cols-2 divide-x divide-[var(--border)]">
                      {columns.map((line, column) => (line === null ? <div key={column} className="bg-[var(--surface)]" /> : row(section, column, line)))}
                    </div>
                  )}
                  {columns.map((line, column) => line !== null && under(section, column, line))}
                </div>
              ))}
            </>
          )}
        </Nearby>
      ))}
      {file.truncated && <Note>The rest of this change is too large to show here. Open the file to read all of it.</Note>}
      {loose.length > 0 && (
        <div data-diff-loose-comments="true" className="border-t border-[var(--border)] pt-2 font-sans text-[11.5px]">
          {loose.map((comment) => (
            <div key={comment.id}>
              <p className="px-3 text-[var(--fg-muted)]">On {linesLabel(comment)}, not part of this change</p>
              <CommentCard comment={comment} actions={commentActions} />
            </div>
          ))}
        </div>
      )}
    </div>
  );
});

function LineNumber({ value }: { value: number | null }) {
  return (
    <span className="w-9 shrink-0 select-none pr-2 text-right text-[10px] leading-[1.76] tabular-nums text-[var(--fg-subtle)]">{value}</span>
  );
}

function Note({ children }: { children: React.ReactNode }) {
  return (
    <p className="border-t border-[var(--border)] bg-[var(--code-bg)] px-3 py-3 font-sans text-[12px] text-[var(--fg-muted)]">{children}</p>
  );
}

function splitAtHunks(lines: PatchLine[]): PatchLine[][] {
  const parts: PatchLine[][] = [];
  for (const line of lines) {
    if (line.kind === "hunk") parts.push([line]);
    else parts.at(-1)?.push(line);
  }
  return parts;
}

function emptyReason(file: DiffFileEntry): string {
  if (file.old_path) return "Renamed. The contents are the same.";
  if (file.status === "??" || file.status.includes("A")) return "This new file is empty.";
  return "Only the file's permissions or hidden characters changed.";
}
