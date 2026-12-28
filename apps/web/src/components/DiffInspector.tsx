import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle, ChevronsDownUp, ChevronsUpDown, Columns2, GitBranch, GitPullRequest, Maximize2, Minimize2, MoreHorizontal, Pilcrow, RefreshCw,
  Search, X,
} from "lucide-react";
import { api, errorText } from "../api";
import { BranchMenu } from "../changes/BranchMenu";
import { ChangedFileRow, type FileActions } from "../changes/ChangedFileRow";
import { count, isNew, readChanges, SPLIT_KEY, SPLIT_WIDTH, undoCommit, type Compared } from "../changes/changes";
import { CommitBox } from "../changes/CommitBox";
import { FindInChanges } from "../changes/FindInChanges";
import { HunkReviewBar } from "../changes/HunkReviewBar";
import { flattenHunks, nextHunkIndex, nextUnreviewedHunk, type HunkRef } from "../changes/hunkReview";
import { Patches } from "../changes/patches";
import { SourceMenu, UNCOMMITTED, type Chosen } from "../changes/SourceMenu";
import { UndoneParts } from "../changes/UndoneParts";
import { isTypingTarget, normalizePath, useCodeReview, type ReviewFinding } from "../review/aiReview";
import { commentActions, useComments, type ReviewComment } from "../review/comments";
import { KEYS } from "../shortcuts";
import type { ChangedFile, ChangeList, DiffHunk, UndonePart } from "../types";
import { CodeReviewBar, type ReviewFindingActions } from "./CodeReviewPanel";
import type { HunkActions } from "./DiffFileBody";
import { FullWindow } from "./FullWindow";
import { PullRequestDialog, type PullRequestForm } from "./PullRequestDialog";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { Tooltip } from "./Tooltip";
import { LineCounts } from "./LineCounts";

/** Changes smaller than this are all open from the start. */
const FEW_FILES = 6;
const FEW_LINES = 400;
/** With more files, only the parts of open ones are counted: all of them would take too long to read. */
const COUNT_ALL = 60;
const NO_COMMENTS: ReviewComment[] = [];
const NO_FINDINGS: ReviewFinding[] = [];

/** What the person wrote and chose here, kept while they look at another thread. */
interface Kept {
  chosen: Chosen;
  message: string;
  pullRequest: PullRequestForm;
  /** The parts they looked at and kept. */
  reviewed: ReadonlySet<string>;
}
const kept = new Map<string, Kept>();
const NOTHING_KEPT: Kept = { chosen: UNCOMMITTED, message: "", pullRequest: { title: "", body: "", base: "", draft: false }, reviewed: new Set() };

/** The result of the last action. It stays until the next one, so an undo or an error can be acted on. */
interface Outcome {
  tone: "success" | "error";
  text: string;
  actions?: { label: string; run: () => void }[];
}

interface Props {
  projectId: string;
  workspaceRoot: string;
  threadId: string | null;
  branchFallback?: string;
  /** The message that comments on the changes go out with. */
  draft: string;
  onGitMutated: () => void;
}

const insertIntoMessage = (text: string) => window.dispatchEvent(new CustomEvent("nb-composer-insert", { detail: { text, append: true } }));
const runInTerminal = (command: string) => window.dispatchEvent(new CustomEvent("nb-terminal-run", { detail: { command } }));
const quoted = (path: string) => `'${path.replace(/'/g, "'\\''")}'`;

export function DiffInspector(props: Props) {
  // Remounted per folder and thread: an answer that arrives late can't show one's changes under another's buttons.
  const scope = `${props.projectId}:${props.threadId ?? ""}:${props.workspaceRoot}`;
  return <Changes key={scope} scope={scope} {...props} />;
}

function Changes({ scope, projectId, threadId, branchFallback, draft, onGitMutated }: Props & { scope: string }) {
  const thread = threadId ?? undefined;
  const [changes, setChanges] = useState<ChangeList | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState("");
  const [busy, setBusy] = useState("");
  /** They pressed Enter during another action. The commit follows when that one worked. */
  const [commitsNext, setCommitsNext] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [undone, setUndone] = useState<UndonePart[]>([]);
  const [showsUndone, setShowsUndone] = useState(false);
  /** Goes up with every undo and restore. A list that was asked for before that is out of date. */
  const undoneNow = useRef(0);
  const [open, setOpen] = useState<Set<string> | null>(null);
  const [filter, setFilter] = useState("");
  const [finding, setFinding] = useState(false);
  const [discarding, setDiscarding] = useState("");
  const [ignoreSpace, setIgnoreSpace] = useState(false);
  const [wantSplit, setWantSplit] = useState(() => localStorage.getItem(SPLIT_KEY) !== "off");
  const [fullWindow, setFullWindow] = useState(false);
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  /** How many files a new pull request would leave out. Null while none is being made. */
  const [leftOut, setLeftOut] = useState<number | null>(null);
  const [width, setWidth] = useState(0);
  const [showDismissed, setShowDismissed] = useState(false);
  const [mine, setMine] = useState<Kept>(() => kept.get(scope) ?? NOTHING_KEPT);
  const [activeHunk, setActiveHunk] = useState<string | null>(null);
  /** The part to bring on screen. */
  const [goingTo, setGoingTo] = useState<HunkRef | null>(null);
  /** Goes up when more patches were read. */
  const [patchesRead, setPatchesRead] = useState(0);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const pendingFocusRef = useRef<{ id: string; file: string; tries: number } | null>(null);
  const focusTimerRef = useRef<number | null>(null);
  const comments = useComments(draft);

  const { chosen, message, reviewed } = mine;
  const editable = chosen.from === UNCOMMITTED.from;
  const reviewTarget = chosen.from === "branch" ? "branch" : "uncommitted";
  /** Its line numbers are those of the files as they are now, not those of an earlier commit or reply. */
  const reviewable = editable || chosen.from === "branch";
  const aiReview = useCodeReview({ projectId, threadId: thread, target: reviewTarget, base: changes?.base ?? undefined });
  const of = useMemo<Compared>(() => ({ projectId, threadId: thread, from: chosen.from, ignoreSpace }), [projectId, thread, chosen.from, ignoreSpace]);
  const patches = useMemo(() => new Patches(of), [of]);
  const reading = useRef(of);

  useEffect(() => patches.subscribe(() => setPatchesRead((n) => n + 1)), [patches]);

  useEffect(() => {
    kept.delete(scope);
    kept.set(scope, mine);
    if (kept.size > 32) {
      const oldest = kept.keys().next().value;
      if (oldest !== undefined) kept.delete(oldest);
    }
  }, [scope, mine]);

  const show = useCallback(
    (next: ChangeList) => {
      setChanges(next);
      setLoadError("");
      const few = next.files.length <= FEW_FILES && next.total_additions + next.total_deletions < FEW_LINES;
      setOpen((prev) => prev ?? new Set(next.files.slice(0, few ? FEW_FILES : 1).map((file) => file.path)));
      return patches.renew(next.files);
    },
    [patches],
  );

  const load = useCallback(async () => {
    reading.current = of;
    setLoading(true);
    const asked = undoneNow.current;
    try {
      const [next, listed] = await Promise.all([readChanges(of), api.undoneHunks(projectId, thread)]);
      if (asked === undoneNow.current) setUndone(listed.undone);
      if (reading.current === of) void show(next);
    } catch (err) {
      if (reading.current === of) setLoadError(errorText(err));
    } finally {
      if (reading.current === of) setLoading(false);
    }
  }, [of, projectId, show, thread]);

  useEffect(() => {
    void load();
    let timer: number | undefined;
    const onTurn = (e: Event) => {
      const detail = (e as CustomEvent<{ projectId?: string; threadId?: string }>).detail;
      if (detail?.projectId && detail.projectId !== projectId) return;
      if (thread && detail?.threadId && detail.threadId !== thread) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => void load(), 300);
    };
    window.addEventListener("nb-turn-complete", onTurn);
    // Files also change in an editor or a terminal while this window is in the background.
    window.addEventListener("focus", load);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener("nb-turn-complete", onTurn);
      window.removeEventListener("focus", load);
    };
  }, [load, projectId, thread]);

  // Before anything is drawn: a line chosen side by side is let go when there is only room for one column.
  useLayoutEffect(() => setWidth(rootRef.current!.clientWidth), [fullWindow]);

  useEffect(() => {
    const el = rootRef.current!;
    const watch = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    watch.observe(el);
    // Moving to the full window or back draws everything anew, so the keyboard would be nowhere.
    if (document.activeElement === document.body) el.focus({ preventScroll: true });
    return () => watch.disconnect();
  }, [fullWindow]);

  /** Runs one git action. Whatever it changed is shown right away, and a failure says why. */
  const act = useCallback(
    async (name: string, failed: string, work: () => Promise<{ diff: ChangeList }>, done?: Outcome) => {
      setBusy(name);
      setDiscarding("");
      try {
        const { diff } = await work();
        setOutcome(done ?? null);
        // The answer lists everything that isn't committed.
        if (ignoreSpace || !editable) await load();
        // Until the parts are read again, the ones on screen have the line numbers of before.
        else await show(diff);
        onGitMutated();
        return true;
      } catch (err) {
        setCommitsNext(false);
        setOutcome({ tone: "error", text: `${failed}: ${errorText(err)}` });
        return false;
      } finally {
        setBusy("");
      }
    },
    [ignoreSpace, editable, load, show, onGitMutated],
  );

  const files = useMemo(() => changes?.files ?? [], [changes]);
  const shown = useMemo(() => {
    const wanted = filter.trim().toLowerCase();
    return wanted ? files.filter((file) => file.path.toLowerCase().includes(wanted)) : files;
  }, [files, filter]);
  const conflicted = useMemo(() => files.filter((file) => file.conflict), [files]);
  const branch = changes?.branch || branchFallback || "";
  const split = wantSplit && width >= SPLIT_WIDTH;
  const allOpen = shown.length > 0 && shown.every((file) => open?.has(file.path));
  const problem = changes ? changes.problem : loadError;
  const countsAll = files.length <= COUNT_ALL;
  useEffect(() => {
    if (!editable || !countsAll) return;
    const stops = files.map((file) => patches.watch(file));
    return () => stops.forEach((stop) => stop());
  }, [editable, countsAll, files, patches]);

  const reviews = editable && !ignoreSpace && !problem;
  const allHunks = useMemo(() => {
    const patchOf = (path: string) => {
      const read = patches.get(path);
      return read && "patch" in read ? read.patch : undefined;
    };
    return reviews ? flattenHunks(shown, patchOf) : [];
  }, [reviews, shown, patches, patchesRead]);

  const goToHunk = useCallback((ref: HunkRef) => {
    setActiveHunk(ref.key);
    setOpen((prev) => new Set(prev).add(ref.filePath));
    setGoingTo({ ...ref });
  }, []);
  // Once its file is open.
  useEffect(() => {
    if (!goingTo) return;
    const file = `[data-diff-file="${CSS.escape(goingTo.filePath)}"]`;
    const part = scrollerRef.current?.querySelector(`${file} [data-diff-hunk="${goingTo.section}"]`);
    // A part far away has a height but nothing in it yet.
    if (part?.firstElementChild) part.firstElementChild.scrollIntoView({ block: "center" });
    else part?.scrollIntoView({ block: "start" });
  }, [goingTo]);

  const stepHunk = (by: 1 | -1) => {
    const at = nextHunkIndex(allHunks, activeHunk, by);
    if (at >= 0) goToHunk(allHunks[at]);
  };

  const keepHunk = useCallback(
    (key: string) => {
      const next = new Set(reviewed);
      const isKept = !next.delete(key);
      if (isKept) next.add(key);
      setMine((prev) => ({ ...prev, reviewed: next }));
      setActiveHunk(key);
      const after = isKept ? nextUnreviewedHunk(allHunks, next, key) : null;
      if (after) goToHunk(after);
    },
    [allHunks, goToHunk, reviewed],
  );

  const listUndone = (next: UndonePart[]) => {
    undoneNow.current++;
    setUndone(next);
  };

  const restorePart = useCallback(
    async ({ id, path, staged }: UndonePart) => {
      let isStaged = false;
      const worked = await act(path, "Could not restore", async () => {
        const answer = await api.restoreHunk(projectId, id, thread);
        listUndone(answer.undone);
        isStaged = answer.staged;
        return answer;
      });
      if (!worked) {
        // Its text can be copied there.
        setShowsUndone(true);
        void load();
      } else {
        setOutcome({ tone: "success", text: `Brought back that part of ${path}.${staged && !isStaged ? " It isn't staged now." : ""}` });
      }
      rootRef.current?.focus({ preventScroll: true });
    },
    [act, load, projectId, thread],
  );

  const undoHunk = useCallback(
    (path: string, hunk: DiffHunk) => {
      void act(path, "Could not undo", async () => {
        const answer = await api.revertHunk(projectId, { path, patch: hunk.patch_text, staged: hunk.staged }, thread);
        listUndone(answer.undone);
        return answer;
      }, { tone: "success", text: `Undid part of ${path}.` }).then((worked) => {
        // What is on screen was out of date.
        if (!worked) void load();
      });
      // The button that was pressed goes away, and the keys should work on.
      rootRef.current?.focus({ preventScroll: true });
    },
    [act, load, projectId, thread],
  );

  const choose = (next: Chosen) => {
    setMine((prev) => ({ ...prev, chosen: next }));
    setChanges(null);
    setOpen(null);
    setOutcome(null);
    setDiscarding("");
    setFilter("");
    setActiveHunk(null);
  };

  const stage = (paths: string[], on: boolean) =>
    act(paths[0] ?? "all", on ? "Could not stage" : "Could not unstage", () => (on ? api.gitStage(projectId, paths, thread) : api.gitUnstage(projectId, paths, thread)));

  const discard = async (file: ChangedFile) => {
    const paths = file.old_path ? [file.path, file.old_path] : [file.path];
    let snapshot = "";
    const ok = await act(file.path, "Could not discard", async () => {
      const answer = await api.gitDiscard(projectId, [file.path], thread);
      snapshot = answer.snapshot;
      return answer;
    });
    if (!ok) return;
    const undo = () =>
      void act(file.path, "Could not undo", () => api.gitUndoDiscard(projectId, snapshot, paths, thread), {
        tone: "success",
        text: `Brought back your changes in ${file.path}.`,
      });
    setOutcome({ tone: "success", text: `Discarded the changes in ${file.path}.`, actions: [{ label: "Undo", run: undo }] });
  };

  const hunkActions = useMemo<HunkActions | null>(() => {
    if (!editable || ignoreSpace) return null;
    return {
      stage: (file, hunk) =>
        void act(file.path, hunk.staged ? "Could not unstage" : "Could not stage", () =>
          api.stageHunk(projectId, { path: file.path, patch: hunk.patch_text, unstage: hunk.staged }, thread),
        ),
      discard: (file, hunk) => undoHunk(file.path, hunk),
      keep: keepHunk,
    };
  }, [act, editable, ignoreSpace, keepHunk, projectId, thread, undoHunk]);

  const takeBack = async (sha: string) => {
    let back = "";
    const ok = await act("undo", "Could not undo the commit", async () => {
      const answer = await undoCommit(projectId, sha, thread);
      back = answer.message;
      return answer;
    });
    if (!ok) return;
    setMine((prev) => ({ ...prev, message: prev.message || back }));
    setOutcome({ tone: "success", text: "Took back the commit. Its changes are staged again." });
  };

  const commit = async () => {
    if (!message.trim() || conflicted.length > 0) return;
    if (busy) return setCommitsNext(busy !== "commit");
    let sha = "";
    const ok = await act("commit", "Could not commit", async () => {
      if (changes!.staged_count === 0) await api.gitStage(projectId, [], thread);
      const answer = await api.gitCommit(projectId, message.trim(), thread);
      sha = answer.sha;
      return answer;
    });
    if (!ok) return void load(); // Staging may have worked before the commit failed.
    setMine((prev) => ({ ...prev, message: "" }));
    setOutcome({
      tone: "success",
      text: `Committed ${sha}${branch ? ` to ${branch}` : ""}.`,
      actions: [
        { label: "Undo", run: () => void takeBack(sha) },
        // In the terminal, where git can ask for a password and its answer can be read.
        { label: "Push", run: () => runInTerminal(`git -C ${quoted(changes!.root)} push -u origin HEAD`) },
      ],
    });
  };

  useEffect(() => {
    if (!commitsNext || busy) return;
    setCommitsNext(false);
    void commit();
  }, [commitsNext, busy]);

  const startPullRequest = async () => {
    try {
      const { files: open } = editable ? { files } : await readChanges({ ...of, from: UNCOMMITTED.from });
      setLeftOut(open.length);
    } catch (err) {
      setOutcome({ tone: "error", text: `Could not start a pull request: ${errorText(err)}` });
    }
  };

  const addToMessage = async (file: ChangedFile) => {
    const patch = await patches.load(file);
    const text = patch?.patch || patch?.hunks.map((hunk) => hunk.patch_text).join("") || "";
    insertIntoMessage(`Look at the changes in \`${pathInProject(file.path)}\` (+${file.additions} -${file.deletions}):\n\`\`\`diff\n${text.slice(0, 3200)}\n\`\`\``);
  };

  /** From the project's folder, where the agent works, as in the files view. The repository can begin above it. */
  const folder = changes?.folder ?? "";
  const pathInProject = (path: string) => (path.startsWith(folder) ? path.slice(folder.length) : "../".repeat(folder.split("/").length - 1) + path);

  const latest = useRef({ stage, discard, addToMessage, pathInProject });
  latest.current = { stage, discard, addToMessage, pathInProject };
  // The same functions for good, so that one file's change doesn't draw thousands of others again.
  const fileActions = useMemo<FileActions>(
    () => ({
      toggle: ({ path }) =>
        setOpen((prev) => {
          const next = new Set(prev);
          if (!next.delete(path)) next.add(path);
          return next;
        }),
      stage: ({ path }, on) => void latest.current.stage([path], on),
      ask: (file) => setDiscarding(file?.path ?? ""),
      discard: (file) => void latest.current.discard(file),
      open: ({ path }) => {
        setFullWindow(false);
        window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: latest.current.pathInProject(path) } }));
      },
      addToMessage: (file) => void latest.current.addToMessage(file),
    }),
    [],
  );
  const actionsForComments = useMemo(() => {
    const actions = commentActions(draft);
    return { ...actions, add: (comment: Omit<ReviewComment, "id">) => actions.add({ ...comment, path: latest.current.pathInProject(comment.path) }) };
  }, [draft]);
  const commentsByPath = useMemo(() => {
    const byPath = new Map<string, ReviewComment[]>();
    for (const comment of comments) byPath.set(comment.path, [...(byPath.get(comment.path) ?? []), comment]);
    return byPath;
  }, [comments]);

  const visibleFindings = useMemo(
    () => (!reviewable ? NO_FINDINGS : showDismissed ? aiReview.findings : aiReview.findings.filter((item) => item.status !== "dismissed")),
    [aiReview.findings, showDismissed, reviewable],
  );
  const findingsByPath = useMemo(() => {
    const byPath = new Map<string, ReviewFinding[]>();
    for (const item of visibleFindings) {
      const key = normalizePath(item.file);
      const bucket = byPath.get(key);
      if (bucket) bucket.push(item);
      else byPath.set(key, [item]);
    }
    return byPath;
  }, [visibleFindings]);
  const activeFinding = aiReview.activeIndex >= 0 ? aiReview.openFindings[aiReview.activeIndex] ?? null : null;
  const activeFindingFile = activeFinding ? normalizePath(activeFinding.file) : null;
  const reviewLatest = useRef(aiReview);
  reviewLatest.current = aiReview;
  const findingActions = useMemo<ReviewFindingActions>(
    () => ({
      onDismiss: (id) => void reviewLatest.current.dismissFinding(id),
      onReopen: (id) => void reviewLatest.current.reopenFinding(id),
      onFix: thread ? (id) => void reviewLatest.current.fixFinding(id) : undefined,
      busyId: aiReview.busyId,
    }),
    [aiReview.busyId, thread],
  );

  const openFile = useCallback((path: string) => setOpen((prev) => (prev?.has(path) ? prev : new Set(prev).add(path))), []);

  useEffect(() => () => {
    if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
  }, []);

  const revealPendingFinding = useCallback(() => {
    const pending = pendingFocusRef.current;
    const scroller = scrollerRef.current;
    if (!pending || !scroller) return;
    const el = scroller.querySelector<HTMLElement>(`[data-ai-finding="${CSS.escape(pending.id)}"]`);
    if (el) {
      pendingFocusRef.current = null;
      el.scrollIntoView({ block: "center" });
      el.focus({ preventScroll: true });
      return;
    }
    if (pending.tries === 0) {
      const row = Array.from(scroller.querySelectorAll<HTMLElement>("[data-diff-file]")).find(
        (node) => normalizePath(node.dataset.diffFile ?? "") === pending.file,
      );
      row?.scrollIntoView({ block: "start" });
    }
    if (pending.tries >= 25) {
      pendingFocusRef.current = null;
      return;
    }
    pending.tries += 1;
    focusTimerRef.current = window.setTimeout(revealPendingFinding, 60);
  }, []);

  const stepToFinding = useCallback(
    (dir: 1 | -1) => {
      const target = reviewLatest.current.stepFinding(dir);
      if (!target) return;
      const norm = normalizePath(target.file);
      const matched = files.find((item) => normalizePath(item.path) === norm)?.path ?? target.file;
      if (filter.trim() && !shown.some((item) => normalizePath(item.path) === norm)) setFilter("");
      openFile(matched);
      if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
      pendingFocusRef.current = { id: target.id, file: norm, tries: 0 };
      focusTimerRef.current = window.setTimeout(revealPendingFinding, 30);
    },
    [files, shown, filter, openFile, revealPendingFinding],
  );

  // Disabling the run button while reviewing blurs it to document.body; restore panel focus so [/] work right away.
  const runReviewAndFocus = useCallback(async () => {
    await reviewLatest.current.runReview();
    if (!document.activeElement || document.activeElement === document.body || document.activeElement === document.documentElement) {
      rootRef.current?.focus({ preventScroll: true });
    }
  }, []);

  const toolbar = (
    <div className="flex h-10 shrink-0 items-center gap-1 border-b border-[var(--border)] px-3 touch:h-13">
      <SourceMenu projectId={projectId} threadId={thread} chosen={chosen} base={changes?.base ?? null} onChoose={choose} />
      {/* What doesn't fit wraps out of sight as a whole, so no number is cut in the middle. */}
      <span className="flex h-[1.5em] min-w-0 flex-1 flex-wrap gap-x-1 overflow-hidden pl-1 tabular-nums text-[var(--fg-muted)]">
        {files.length > 0 && (
          <>
            <span>{count(files.length, "file")}</span>
            <LineCounts added={changes!.total_additions} removed={changes!.total_deletions} />
          </>
        )}
      </span>
      {files.length > 0 && (
        <>
          <Tooltip label="Find in all changes" shortcut={KEYS.find} side="bottom">
            <button type="button" data-diff-find-toggle="true" aria-pressed={finding} onClick={() => setFinding(!finding)} className="nb-tool-btn">
              <Search className="h-3.5 w-3.5" />
            </button>
          </Tooltip>
          <Tooltip label={fullWindow ? "Back to the side panel" : "Full window"} side="bottom">
            <button type="button" data-diff-full-window="true" aria-pressed={fullWindow} onClick={() => setFullWindow(!fullWindow)} className="nb-tool-btn">
              {fullWindow ? <Minimize2 className="h-3.5 w-3.5" /> : <Maximize2 className="h-3.5 w-3.5" />}
            </button>
          </Tooltip>
        </>
      )}
      <Tooltip label="More" side="bottom" disabled={menu !== null}>
        <button
          type="button"
          data-diff-menu="true"
          aria-haspopup="menu"
          aria-expanded={menu !== null}
          onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })}
          className="nb-tool-btn"
        >
          <MoreHorizontal className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
      {menu && (
        <RowMenu anchor={menu} label="Changes" onClose={() => setMenu(null)} className="w-60">
          {width >= SPLIT_WIDTH && (
            <MenuItem
              icon={Columns2}
              checked={wantSplit}
              onSelect={() => {
                localStorage.setItem(SPLIT_KEY, wantSplit ? "off" : "on");
                setWantSplit(!wantSplit);
              }}
            >
              Old and new side by side
            </MenuItem>
          )}
          <MenuItem icon={Pilcrow} checked={ignoreSpace} data-diff-ignore-space="true" onSelect={() => setIgnoreSpace(!ignoreSpace)}>
            Hide changes of spaces
          </MenuItem>
          {shown.length > 1 && (
            <MenuItem
              icon={allOpen ? ChevronsDownUp : ChevronsUpDown}
              data-diff-expand-all="true"
              onSelect={() => setOpen(new Set(allOpen ? [] : shown.map((file) => file.path)))}
            >
              {allOpen ? "Close all files" : "Open all files"}
            </MenuItem>
          )}
          <MenuItem icon={RefreshCw} onSelect={() => void load()}>Refresh</MenuItem>
          {branch && (
            <>
              <MenuDivider />
              <MenuItem icon={GitPullRequest} data-diff-open-pr-btn="true" onSelect={() => void startPullRequest()}>Create a pull request</MenuItem>
            </>
          )}
        </RowMenu>
      )}
    </div>
  );

  const branchMenu = branch && (
    <BranchMenu
      projectId={projectId}
      threadId={thread}
      branch={branch}
      busy={busy !== ""}
      onSwitch={(name, create) =>
        act("branch", create ? "Could not create the branch" : "Could not switch", () => api.gitCheckout(projectId, name, create, thread), {
          tone: "success",
          text: create ? `Created ${name} and switched to it.` : `Switched to ${name}.`,
        })
      }
    />
  );

  const list = problem ? (
    <Empty title={changes?.not_a_repo ? "This folder isn't tracked by Git" : "Could not read the changes"}>
      {changes?.not_a_repo ? (
        <>
          <p>Git keeps a history of your files, so you can see and undo what an agent changed.</p>
          <button
            type="button"
            onClick={() => runInTerminal(`git init ${quoted(changes.root)}`)}
            className="mt-3 h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] touch:h-11"
          >
            Start tracking it
          </button>
        </>
      ) : (
        <>
          <p role="alert" className="break-words">{problem}</p>
          <button
            type="button"
            onClick={() => void load()}
            className="mt-3 h-8 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 font-medium hover:bg-[var(--surface-hover)] touch:h-11"
          >
            Try again
          </button>
        </>
      )}
    </Empty>
  ) : !changes ? (
    <p role="status" className="py-10 text-center text-[var(--fg-muted)]">Reading the changes…</p>
  ) : files.length === 0 ? (
    <Empty title={ignoreSpace ? "Only spaces changed, or nothing at all" : "No changes"}>
      <p>
        {!editable ? "Nothing in the files is different."
          : branch ? `Everything is committed to ${branch}. Edits by you or an agent show up here.`
          : "Edits by you or an agent show up here."}
      </p>
    </Empty>
  ) : shown.length === 0 ? (
    <Empty title={`No changed file is called “${filter.trim()}”`} />
  ) : (
    <ul className="space-y-2">
      {shown.map((file) => {
        const normPath = normalizePath(file.path);
        return (
          <ChangedFileRow
            key={file.path}
            file={file}
            isOpen={open?.has(file.path) ?? false}
            split={split}
            patches={patches}
            comments={commentsByPath.get(pathInProject(file.path)) ?? NO_COMMENTS}
            commentActions={actionsForComments}
            actions={fileActions}
            hunkActions={hunkActions}
            editable={editable}
            asking={discarding === file.path}
            busy={busy !== ""}
            reviewedHunks={reviewed}
            activeHunkKey={activeHunk}
            onFocusHunk={setActiveHunk}
            findings={findingsByPath.get(normPath) ?? NO_FINDINGS}
            activeFindingId={activeFindingFile === normPath ? activeFinding?.id ?? null : null}
            findingActions={findingActions}
          />
        );
      })}
    </ul>
  );

  const view = (
    <div
      ref={rootRef}
      tabIndex={-1}
      data-diff-inspector="true"
      data-nb-loading={changes || problem ? undefined : "true"}
      aria-busy={loading}
      onKeyDown={(e) => {
        if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f" && files.length > 0) {
          e.preventDefault();
          e.stopPropagation();
          setFinding(true);
          return;
        }
        if (!e.metaKey && !e.ctrlKey && !e.altKey && reviewable && !isTypingTarget(e.target) && aiReview.openFindings.length > 0) {
          if (e.key === "]" || e.key === "[") {
            e.preventDefault();
            stepToFinding(e.key === "]" ? 1 : -1);
            return;
          }
        }
        if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || !(e.target instanceof Element)) return;
        // Writing a comment, or a menu or dialog that belongs to the panel but lies over it.
        if (!e.currentTarget.contains(e.target) || e.target.closest("input, textarea, select")) return;
        const key = e.key.toLowerCase();
        if (!editable || !/^[jkynu]$/.test(key)) return;
        // Also when there is nothing to do: any other letter starts a message.
        e.preventDefault();
        if (key === "u") {
          if (!e.repeat && busy === "" && undone.length > 0) void restorePart(undone[undone.length - 1]);
          return;
        }
        const active = allHunks.find((ref) => ref.key === activeHunk);
        // Someone who reads a finding may be far from the part that is marked.
        if (allHunks.length === 0 || (/[yn]/.test(key) && e.target.closest("[data-ai-finding]"))) return;
        if (key === "j" || key === "k") stepHunk(key === "j" ? 1 : -1);
        // Nothing is decided about a part that nobody can see.
        else if (!active) stepHunk(1);
        else if (!open?.has(active.filePath)) goToHunk(active);
        // A key that is held down would go through everything.
        else if (e.repeat) return;
        else if (key === "y") keepHunk(active.key);
        else if (busy === "") {
          undoHunk(active.filePath, active.hunk);
          const after = nextUnreviewedHunk(allHunks, reviewed, active.key);
          if (after) goToHunk(after);
        }
      }}
      className="flex h-full min-h-0 flex-col text-[12px] text-[var(--fg)] focus:outline-none"
    >
      {toolbar}
      {finding && files.length > 0 && (
        <FindInChanges
          of={of}
          files={shown}
          patches={patches}
          scroller={scrollerRef}
          onOpen={openFile}
          onClose={() => {
            setFinding(false);
            rootRef.current?.focus({ preventScroll: true });
          }}
        />
      )}
      <div ref={scrollerRef} data-diff-scroller="true" className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-3">
        {changes && loadError && (
          <p role="alert" className="flex items-center gap-2 rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-2.5 py-2">
            <span className="min-w-0 flex-1">This may be out of date: {loadError}</span>
            <button type="button" onClick={() => void load()} className="shrink-0 rounded-md px-2 font-medium text-[var(--accent)] touch:h-11">Try again</button>
          </p>
        )}
        {outcome && (
          <div
            data-diff-outcome={outcome.tone}
            role={outcome.tone === "error" ? "alert" : "status"}
            className={`flex items-start gap-1 rounded-lg border py-2 pl-2.5 pr-1.5 ${
              outcome.tone === "error" ? "border-[var(--danger)]/35 bg-[var(--danger)]/10" : "border-[var(--success)]/35 bg-[var(--success)]/10"
            }`}
          >
            <p className="max-h-48 min-w-0 flex-1 overflow-y-auto whitespace-pre-wrap break-words py-0.5">{outcome.text}</p>
            {outcome.actions?.map(({ label, run }) => (
              <button
                key={label}
                type="button"
                disabled={busy !== ""}
                onClick={run}
                className="h-6 shrink-0 rounded-md px-2 font-medium text-[var(--accent)] hover:bg-[var(--surface-hover)] touch:h-11"
              >
                {label}
              </button>
            ))}
            <button type="button" aria-label="Dismiss" title="Dismiss" onClick={() => setOutcome(null)} className="nb-tool-btn !h-6 !min-w-6 touch:!h-11 touch:!min-w-11">
              <X className="h-3 w-3" />
            </button>
          </div>
        )}
        {changes && changes.left_out.length > 0 && (
          <div data-git-left-out="true" className="rounded-lg border border-[var(--warning)]/35 bg-[var(--warning)]/10 px-3 py-2.5">
            <p className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
              {changes.question?.changed ? "Programs that you allowed here have changed" : "Settings in this folder start programs"}
            </p>
            <p className="mt-1 text-[var(--fg-muted)]">
              {changes.question?.changed
                ? `NB Code leaves them out until you allow them again. An agent may have changed them${changes.question.sandboxed ? "" : ", and they would run outside of its sandbox when you commit or push"}.`
                : "NB Code and its agents leave them out, because whoever made this folder could have added them. Allow them if you know them, such as checks before a commit or tools for your agents."}
            </p>
            <ul className="mt-1.5 max-h-28 space-y-0.5 overflow-y-auto font-mono text-[11.5px]">
              {changes.left_out.map((program) => <li key={program} className="break-all">{program}</li>)}
            </ul>
            {changes.question?.text && (
              <details open={changes.question.changed} className="mt-1.5">
                <summary className="cursor-pointer font-medium touch:py-3">{changes.question.changed ? "What changed" : "What they do"}</summary>
                <pre
                  data-git-programs-text="true"
                  tabIndex={0}
                  className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] px-2.5 py-2 text-[11.5px] leading-[1.6] [overflow-wrap:anywhere]"
                >
                  {changes.question.text}
                </pre>
              </details>
            )}
            {changes.question && (
              <p data-git-programs-limits="true" className="mt-1.5 text-[var(--fg-muted)]">
                {changes.question.sandboxed && "An agent works in the sandbox in this project, so its hooks, filters and merge tools run in there too. "}
                {changes.question.stay_off.length > 0 && `These are for other computers and stay off until no agent does: ${changes.question.stay_off.join(", ")}. `}
                NB Code shows the files that they name. It doesn't look at installed packages, build folders, or the settings and downloads of the tools they start.
              </p>
            )}
            <button
              type="button"
              data-git-allow-programs="true"
              disabled={busy !== ""}
              onClick={() => void act("allow", "Could not allow them", () => api.gitAllowPrograms(projectId, thread, changes.question?.digest, changes.settings))}
              className="mt-2 h-7 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 font-medium hover:bg-[var(--surface-hover)] touch:h-11"
            >
              Allow in this project
            </button>
          </div>
        )}
        {changes?.way && (
          <div data-git-new-address="true" className="rounded-lg border border-[var(--warning)]/35 bg-[var(--warning)]/10 px-3 py-2.5">
            <p className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
              This project now leads to another address
            </p>
            <p className="mt-1 break-all font-mono text-[11.5px]">{changes.way.text}</p>
            <p className="mt-1 text-[var(--fg-muted)]">
              NB Code sent nothing there and used no sign-in. An agent may have changed the address. If you know it, allow it and try again.
            </p>
            <button
              type="button"
              data-git-allow-address="true"
              disabled={busy !== ""}
              onClick={() => void act("allow-address", "Could not allow it", () => api.gitAllowAddress(projectId, changes.way!.digest, thread))}
              className="mt-2 h-7 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 font-medium hover:bg-[var(--surface-hover)] touch:h-11"
            >
              Allow this address
            </button>
          </div>
        )}
        {conflicted.length > 0 && (
          <div className="rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2.5">
            <p className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="h-3.5 w-3.5 text-[var(--danger)]" />
              {count(conflicted.length, "file")} changed on both sides of a merge
            </p>
            <p className="mt-1 text-[var(--fg-muted)]">Edit each file until it reads as you want, then mark it as resolved. You can commit when all are resolved.</p>
            <button
              type="button"
              onClick={() =>
                insertIntoMessage(
                  `Resolve the merge conflicts in these files, keep what both sides intended, and explain each choice:\n${conflicted.map((file) => `- \`${pathInProject(file.path)}\``).join("\n")}`,
                )
              }
              className="mt-2 h-7 rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 font-medium hover:bg-[var(--surface-hover)] touch:h-11"
            >
              Ask the agent to resolve them
            </button>
          </div>
        )}
        {editable && changes && !problem && (files.length > 0 ? (
          <CommitBox
            projectId={projectId}
            threadId={thread}
            changes={changes}
            message={message}
            busy={commitsNext ? "commit" : busy}
            onMessage={(next) => setMine((prev) => ({ ...prev, message: next }))}
            onCommit={() => void commit()}
            // Staging a conflicted file tells git it is resolved, so that stays a decision per file.
            onStageAll={() => void stage(conflicted.length ? files.filter((file) => file.unstaged && !file.conflict).map((file) => file.path) : [], true)}
            onUnstageAll={() => void stage([], false)}
            onProblem={(text) => setOutcome({ tone: "error", text })}
          >
            {branchMenu}
          </CommitBox>
        ) : (
          branchMenu
        ))}
        {!editable && changes && !problem && (
          <div data-diff-about="true" className="flex flex-wrap items-center gap-2">
            <p className="min-w-0 flex-1 basis-40 [overflow-wrap:anywhere] text-[var(--fg-muted)]">
              {chosen.from === "branch" ? `Everything since ${changes.base}, committed or not` : chosen.label}
            </p>
            {chosen.from === "branch" && files.length > 0 && (
              <button
                type="button"
                onClick={() => void startPullRequest()}
                className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)] touch:h-11"
              >
                <GitPullRequest className="h-3.5 w-3.5" />
                Create a pull request
              </button>
            )}
          </div>
        )}
        {files.length > FEW_FILES && (
          <label className="flex h-8 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)] touch:h-11">
            <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
            <input
              data-diff-filter-input="true"
              aria-label="Filter changed files"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              onKeyDown={(e) => {
                if (e.key !== "Escape" || !filter) return;
                e.preventDefault();
                e.stopPropagation();
                setFilter("");
              }}
              placeholder="Filter by name"
              className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
            />
          </label>
        )}
        {reviewable && ((changes && !problem && files.length > 0) || aiReview.review !== null) && (
          <CodeReviewBar
            mode="changes"
            settings={aiReview.settings}
            onChooseReviewer={(reviewer) => void aiReview.chooseReviewer(reviewer)}
            review={aiReview.review}
            findings={aiReview.findings}
            openFindings={aiReview.openFindings}
            running={aiReview.running}
            error={aiReview.error}
            notice={aiReview.notice}
            activeIndex={aiReview.activeIndex}
            showDismissed={showDismissed}
            onToggleShowDismissed={() => setShowDismissed((prev) => !prev)}
            onRun={() => void runReviewAndFocus()}
            onStep={stepToFinding}
            onDismissError={aiReview.clearError}
            onDismissNotice={aiReview.clearNotice}
          />
        )}
        {editable && undone.length > 0 && (
          <UndoneParts
            parts={undone}
            isOpen={showsUndone}
            busy={busy !== ""}
            onToggle={() => setShowsUndone((prev) => !prev)}
            onRestore={(part) => void restorePart(part)}
          />
        )}
        {allHunks.length > 0 && (
          <HunkReviewBar
            reviewed={allHunks.filter((ref) => reviewed.has(ref.key)).length}
            total={allHunks.length}
            countsAll={countsAll}
            onStep={stepHunk}
          />
        )}
        {list}
        {editable && files.length > 1000 && files.some(isNew) && (
          <p className="py-2 text-center text-[var(--fg-muted)]">
            Folders that Git should skip can be listed in a <code className="font-mono">.gitignore</code> file.
          </p>
        )}
      </div>
    </div>
  );

  return (
    <>
      {fullWindow ? <FullWindow label="Changes" onClose={() => setFullWindow(false)}>{view}</FullWindow> : view}
      {leftOut !== null && (
        <PullRequestDialog
          projectId={projectId}
          threadId={thread}
          branch={branch}
          uncommitted={leftOut}
          form={mine.pullRequest}
          onForm={(change) => setMine((prev) => ({ ...prev, pullRequest: { ...prev.pullRequest, ...change } }))}
          onCreated={() => {
            setMine((prev) => ({ ...prev, pullRequest: NOTHING_KEPT.pullRequest }));
            onGitMutated();
          }}
          onClose={() => setLeftOut(null)}
        />
      )}
    </>
  );
}

function Empty({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <div data-diff-empty="true" className="px-6 py-10 text-center text-[12.5px] text-[var(--fg-muted)]">
      <GitBranch className="mx-auto mb-2.5 h-5 w-5 text-[var(--fg-subtle)]" />
      <h3 className="mb-1 text-[13px] font-medium text-[var(--fg)]">{title}</h3>
      {children}
    </div>
  );
}
