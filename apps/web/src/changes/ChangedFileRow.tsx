import { memo, useCallback, useMemo, useState } from "react";
import { Check, ChevronRight, Copy, FileText, MessageSquare, Minus, MoreHorizontal, RotateCcw, Send } from "lucide-react";
import { ReviewFindingBadge, ReviewFindingCard, type ReviewFindingActions } from "../components/CodeReviewPanel";
import { copyText } from "../components/CopyButton";
import { DiffFileBody, sectionsOf, type HunkActions } from "../components/DiffFileBody";
import { anchorAtPointer, MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import { findingsForLine, type ReviewFinding } from "../review/aiReview";
import type { CommentActions, ReviewComment } from "../review/comments";
import type { ChangedFile, DiffFileEntry } from "../types";
import { count, discardEffect, statusOf } from "./changes";
import { Nearby } from "./Nearby";
import { usePatch, type Patches } from "./patches";
import { LineCounts } from "../components/LineCounts";

const CLOSED_HEIGHT = 34;
const LINE_HEIGHT = 17.6;

export interface FileActions {
  toggle: (file: ChangedFile) => void;
  stage: (file: ChangedFile, on: boolean) => void;
  /** Asks whether to discard the file, or takes the question back. */
  ask: (file: ChangedFile | null) => void;
  discard: (file: ChangedFile) => void;
  open: (file: ChangedFile) => void;
  addToMessage: (file: ChangedFile) => void;
}

interface Props {
  file: ChangedFile;
  isOpen: boolean;
  split: boolean;
  patches: Patches;
  comments: ReviewComment[];
  commentActions: CommentActions;
  actions: FileActions;
  /** Null where nothing can be staged or discarded, or only whole files. */
  hunkActions: HunkActions | null;
  /** Staged and discarded can only be what isn't committed. */
  editable: boolean;
  asking: boolean;
  busy: boolean;
  reviewedHunks: ReadonlySet<string>;
  activeHunkKey: string | null;
  onFocusHunk: (key: string) => void;
  findings?: ReviewFinding[];
  activeFindingId?: string | null;
  findingActions?: ReviewFindingActions;
  prUrl?: string | null;
}

/** One changed file in the list, and under it what changed. */
export const ChangedFileRow = memo(function ChangedFileRow(props: Props) {
  const { file, isOpen, editable, asking, busy, actions, comments, findings } = props;
  const status = statusOf(file);
  const slash = file.path.lastIndexOf("/") + 1;
  const checked = file.staged ? (file.unstaged ? "mixed" : true) : false;
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  const [copied, setCopied] = useState(false);
  const copyPath = async () => {
    if (!(await copyText(file.path))) return;
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  };
  return (
    <Nearby
      as="li"
      data-diff-file={file.path}
      height={isOpen ? CLOSED_HEIGHT + 28 + (file.additions + file.deletions + 6) * LINE_HEIGHT + (findings?.length ?? 0) * 110 : CLOSED_HEIGHT}
      className="rounded-xl border border-[var(--border)] bg-[var(--surface)] [overflow:clip]"
    >
      {() => (
        <>
          <div
            onContextMenu={(e) => {
              e.preventDefault();
              setMenu(anchorAtPointer(e));
            }}
            className={`sticky -top-3 z-10 flex items-center gap-1 bg-[var(--surface)] pr-1.5 hover:bg-[var(--surface-hover)] ${editable && !file.conflict ? "" : "pl-1.5"}`}
          >
            {editable && !file.conflict && (
              <Tooltip label={checked === true ? "Leave out of the next commit" : "Stage for the next commit"}>
                <button
                  type="button"
                  role="checkbox"
                  aria-checked={checked}
                  aria-label={`Stage ${file.path}`}
                  data-diff-stage-file={file.path}
                  disabled={busy}
                  onClick={() => actions.stage(file, checked !== true)}
                  className="group/check flex h-8 w-8 shrink-0 items-center justify-center touch:h-11 touch:w-11"
                >
                  <span
                    className={`flex h-4 w-4 items-center justify-center rounded border ${
                      checked ? "border-[var(--accent)] bg-[var(--accent)] text-[var(--accent-fg)]" : "border-[var(--border-strong)] group-hover/check:border-[var(--accent)]"
                    }`}
                  >
                    {checked === "mixed" ? <Minus className="h-3 w-3" /> : checked && <Check className="h-3 w-3" />}
                  </span>
                </button>
              </Tooltip>
            )}
            <button
              type="button"
              data-diff-toggle-file="true"
              aria-expanded={isOpen}
              title={file.old_path ? `${file.old_path} → ${file.path}` : file.path}
              onClick={() => actions.toggle(file)}
              className="flex h-8 min-w-0 flex-1 items-center gap-1.5 text-left touch:h-11"
            >
              <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform ${isOpen ? "rotate-90" : ""}`} />
              <span className="flex min-w-0 flex-1 items-baseline gap-1.5 font-mono text-[11.5px]">
                <span className="max-w-full shrink-0 truncate">{file.path.slice(slash)}</span>
                <span className="min-w-0 truncate text-[10.5px] text-[var(--fg-subtle)]">{file.path.slice(0, slash)}</span>
              </span>
              {findings && findings.length > 0 && <ReviewFindingBadge findings={findings} />}
              {comments.length > 0 && (
                <span className="flex shrink-0 items-center gap-0.5 tabular-nums text-[11px] text-[var(--accent)]" title={count(comments.length, "comment")}>
                  <MessageSquare className="h-3 w-3" />
                  {comments.length}
                </span>
              )}
              <span className={`shrink-0 text-[10.5px] font-medium ${status.tone}`}>{status.label}</span>
              {!file.binary && !file.conflict && (
                <LineCounts added={file.additions} removed={file.deletions} className="text-[10.5px]" />
              )}
            </button>
            {editable && file.conflict && (
              <button
                type="button"
                disabled={busy}
                onClick={() => actions.stage(file, true)}
                className="h-6 shrink-0 rounded-md border border-[var(--border-strong)] px-2 text-[11px] font-medium hover:bg-[var(--surface-active)] touch:h-11"
              >
                Mark as resolved
              </button>
            )}
            <Tooltip label={copied ? "Copied" : "More"}>
              <button
                type="button"
                data-diff-file-menu={file.path}
                aria-label={`Actions for ${file.path}`}
                aria-haspopup="menu"
                aria-expanded={!!menu}
                onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })}
                className="nb-tool-btn"
              >
                {copied ? <Check className="h-3.5 w-3.5 text-[var(--success)]" /> : <MoreHorizontal className="h-3.5 w-3.5" />}
              </button>
            </Tooltip>
            {menu && (
              <RowMenu anchor={menu} label={`Actions for ${file.path}`} onClose={() => setMenu(null)}>
                {status.label !== "Deleted" && (
                  <MenuItem icon={FileText} onSelect={() => actions.open(file)} data-diff-open-file="true">
                    Open file
                  </MenuItem>
                )}
                {!file.binary && (
                  <MenuItem icon={Send} onSelect={() => actions.addToMessage(file)} data-diff-add-file="true">
                    Add to message
                  </MenuItem>
                )}
                <MenuItem icon={Copy} onSelect={() => void copyPath()}>
                  Copy path
                </MenuItem>
                {editable && (
                  <>
                    <MenuDivider />
                    <MenuItem icon={RotateCcw} disabled={busy} onSelect={() => actions.ask(file)} data-diff-discard-file={file.path}>
                      Discard changes…
                    </MenuItem>
                  </>
                )}
              </RowMenu>
            )}
          </div>

          {asking && (
            <div
              role="alertdialog"
              aria-label={`Discard changes in ${file.path}?`}
              onKeyDown={(e) => {
                if (e.key !== "Escape") return;
                e.preventDefault();
                e.stopPropagation();
                actions.ask(null);
              }}
              className="flex flex-wrap items-center gap-2 border-t border-[var(--danger)]/30 bg-[var(--danger)]/10 px-3 py-2"
            >
              <p className="min-w-0 flex-1 basis-56">{discardEffect(file)} You can undo it afterwards.</p>
              <button type="button" onClick={() => actions.ask(null)} className="h-7 rounded-md px-2.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] touch:h-11">
                Cancel
              </button>
              <button
                type="button"
                autoFocus
                data-diff-discard-confirm="true"
                onClick={() => actions.discard(file)}
                className="h-7 rounded-md bg-[var(--danger)] px-2.5 font-medium text-[var(--danger-fg)] touch:h-11"
              >
                Discard
              </button>
            </div>
          )}
          {isOpen && <Opened {...props} />}
        </>
      )}
    </Nearby>
  );
});

function Opened({
  file,
  split,
  patches,
  comments,
  commentActions,
  hunkActions,
  busy,
  reviewedHunks,
  activeHunkKey,
  onFocusHunk,
  findings,
  activeFindingId,
  findingActions,
  prUrl,
}: Props) {
  const read = usePatch(patches, file);
  if (!read) {
    return <p data-nb-loading="true" className="border-t border-[var(--border)] px-3 py-3 text-[var(--fg-muted)]">Reading the changes…</p>;
  }
  if ("error" in read) {
    return (
      <p role="alert" className="border-t border-[var(--border)] px-3 py-3">
        Could not read the changes: {read.error}{" "}
        <button type="button" onClick={() => patches.retry(file)} className="font-medium text-[var(--accent)] touch:min-h-11">Try again</button>
      </p>
    );
  }
  return (
    <OpenedBody
      entry={entryOf(file, read.patch)}
      split={split}
      comments={comments}
      commentActions={commentActions}
      hunkActions={file.conflict ? null : hunkActions}
      busy={busy}
      reviewedHunks={reviewedHunks}
      activeHunkKey={activeHunkKey}
      onFocusHunk={onFocusHunk}
      findings={findings}
      activeFindingId={activeFindingId}
      findingActions={findingActions}
      prUrl={prUrl}
    />
  );
}

function OpenedBody({
  entry,
  split,
  comments,
  commentActions,
  hunkActions,
  busy,
  reviewedHunks,
  activeHunkKey,
  onFocusHunk,
  findings,
  activeFindingId,
  findingActions,
  prUrl,
}: {
  entry: DiffFileEntry;
  split: boolean;
  comments: ReviewComment[];
  commentActions: CommentActions;
  hunkActions: HunkActions | null;
  busy: boolean;
  reviewedHunks: ReadonlySet<string>;
  activeHunkKey: string | null;
  onFocusHunk: (key: string) => void;
  findings?: ReviewFinding[];
  activeFindingId?: string | null;
  findingActions?: ReviewFindingActions;
  prUrl?: string | null;
}) {
  const { visibleNewLines, placedCount, loose } = useMemo(() => {
    const visibleNewLines = new Set<number>();
    if (!findings?.length || !findingActions) {
      return { visibleNewLines, placedCount: 0, loose: [] as ReviewFinding[] };
    }
    if (!entry.binary) {
      for (const section of sectionsOf(entry)) {
        for (const line of section.lines) {
          if (line.kind !== "del" && line.newLine !== null) visibleNewLines.add(line.newLine);
        }
      }
    }
    const loose: ReviewFinding[] = [];
    let placedCount = 0;
    for (const finding of findings) {
      if (visibleNewLines.has(finding.end_line)) placedCount += 1;
      else loose.push(finding);
    }
    return { visibleNewLines, placedCount, loose };
  }, [entry, findings, findingActions]);

  const between = useCallback(
    (line: number, side: "new" | "old") => {
      if (side !== "new" || !findings?.length || !findingActions) return undefined;
      const here = findingsForLine(findings, entry.path, line);
      if (here.length === 0) return undefined;
      return (
        <div className="space-y-1.5">
          {here.map((finding) => (
            <ReviewFindingCard
              key={finding.id}
              finding={finding}
              active={finding.id === activeFindingId}
              prUrl={prUrl}
              actions={findingActions}
            />
          ))}
        </div>
      );
    },
    [findings, findingActions, entry.path, activeFindingId, prUrl],
  );

  return (
    <>
      {loose.length > 0 && findingActions && (
        <div data-ai-loose-findings="true" className="space-y-1.5 border-t border-[var(--border)] p-2">
          {loose.map((finding) => (
            <ReviewFindingCard
              key={finding.id}
              finding={finding}
              active={finding.id === activeFindingId}
              prUrl={prUrl}
              actions={findingActions}
            />
          ))}
        </div>
      )}
      <DiffFileBody
        file={entry}
        split={split}
        comments={comments}
        commentActions={commentActions}
        hunkActions={hunkActions}
        busy={busy}
        reviewedHunks={reviewedHunks}
        activeHunkKey={activeHunkKey}
        onFocusHunk={onFocusHunk}
        between={placedCount > 0 && visibleNewLines.size > 0 ? between : undefined}
      />
    </>
  );
}

const entries = new WeakMap<object, DiffFileEntry>();
/** The same object for the same text, so that nothing is drawn again when only the list was read. */
function entryOf(file: ChangedFile, patch: object & Pick<DiffFileEntry, "patch" | "hunks" | "truncated">): DiffFileEntry {
  const known = entries.get(patch);
  if (known && known.status === file.status && known.binary === file.binary) return known;
  const entry = { ...file, ...patch, binary: file.binary };
  entries.set(patch, entry);
  return entry;
}
