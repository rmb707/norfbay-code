import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { ChevronRight, ChevronsDownUp, ChevronsUpDown, Columns2, ExternalLink, Loader2, MessageSquare, Search, Send } from "lucide-react";
import { ActionDialog } from "../components/ActionDialog";
import { SPLIT_KEY, SPLIT_WIDTH, statusOf } from "../changes/changes";
import { CodeReviewBar, ReviewFindingBadge, ReviewFindingCard, type ReviewFindingActions } from "../components/CodeReviewPanel";
import { DiffFileBody, parsePatch } from "../components/DiffFileBody";
import { Tooltip } from "../components/Tooltip";
import { findingsForLine, isTypingTarget, normalizePath, useCodeReview, type ReviewFinding } from "../review/aiReview";
import type { CommentActions, ReviewComment } from "../review/comments";
import type { DiffFileEntry } from "../types";
import { Failure, FIELD, PRIMARY, ProblemNote, QUIET, SECONDARY } from "./parts";
import { count, problemOf, pullRequests, type CommentThread, type HostProblem, type PullRequest, filesAt, siteOf } from "./pulls";
import { ThreadCard } from "./PullRequestTalk";
import { LineCounts } from "../components/LineCounts";
import type { Pull } from "./usePull";

/** A review that isn't sent yet, kept while the person looks elsewhere. */
interface ReviewDraft {
  comments: ReviewComment[];
  body: string;
}
const NOTHING: ReviewDraft = { comments: [], body: "" };
const NO_FINDINGS: ReviewFinding[] = [];
const unsent = new Map<string, ReviewDraft>();

export function useReviewDraft(url: string) {
  const [draft, setDraft] = useState(() => unsent.get(url) ?? NOTHING);
  useEffect(() => {
    unsent.set(url, draft);
  }, [url, draft]);
  const actions = useMemo<CommentActions>(() => {
    const change = (edit: (comments: ReviewComment[]) => ReviewComment[]) => setDraft((prev) => ({ ...prev, comments: edit(prev.comments) }));
    return {
      add: (comment) => change((all) => [...all, { ...comment, id: `${Date.now()}-${all.length}` }]),
      edit: (id, text) => change((all) => all.map((comment) => (comment.id === id ? { ...comment, text } : comment))),
      remove: (id) => change((all) => all.filter((comment) => comment.id !== id)),
    };
  }, []);
  const setBody = useCallback((body: string) => setDraft((prev) => ({ ...prev, body })), []);
  const clear = useCallback(() => setDraft(NOTHING), []);
  return { ...draft, actions, setBody, clear };
}
type Review = ReturnType<typeof useReviewDraft>;

const placeIn = ({ path, from, to }: ReviewComment) => `${path}:${from === to ? to : `${from}-${to}`}`;

/** The lines of a file as they are numbered in its patch: removed ones on the old side, all others on the new. */
function linesOf(file: DiffFileEntry) {
  const lines = new Map<string, string>();
  const newOf = new Map<number, number>();
  for (const { kind, oldLine, newLine, body } of parsePatch(file.patch)) {
    if (kind === "del") lines.set(`old:${oldLine}`, body);
    else if (kind === "add" || kind === "ctx") lines.set(`new:${newLine}`, body);
    if (kind === "ctx") newOf.set(oldLine!, newLine!);
  }
  return { lines, newOf };
}

/** The changed files, with what was said about their lines and the person's own review. */
export function PullRequestFiles({
  it,
  pull,
  projectId,
  threadId,
  review,
  onSendToChat,
}: {
  it: Pull;
  pull: PullRequest;
  projectId: string;
  threadId: string | null;
  review: Review;
  onSendToChat: (text: string) => void;
}) {
  const [files, setFiles] = useState<DiffFileEntry[] | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [open, setOpen] = useState<Set<string> | null>(null);
  const [filter, setFilter] = useState("");
  const [wantSplit, setWantSplit] = useState(() => localStorage.getItem(SPLIT_KEY) !== "off");
  const [width, setWidth] = useState(0);
  const [finishing, setFinishing] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [showDismissed, setShowDismissed] = useState(false);
  /** The commit the files on screen are from. A review is about that one. */
  const [readAt, setReadAt] = useState(pull.head);
  const root = useRef<HTMLDivElement>(null);
  const pendingFocusRef = useRef<{ id: string; file: string; tries: number } | null>(null);
  const focusTimerRef = useRef<number | null>(null);
  const { url, head } = pull;
  const aiReview = useCodeReview({ projectId, threadId: threadId ?? undefined, target: "pr", prUrl: url });

  useEffect(() => {
    let current = true;
    setProblem(null);
    pullRequests.files(url).then(
      ({ files: next }) => {
        if (!current) return;
        setFiles(next);
        setReadAt(head);
        const small = next.length <= 6 && next.reduce((sum, file) => sum + file.additions + file.deletions, 0) < 400;
        setOpen((prev) => prev ?? new Set(next.slice(0, small ? 6 : 1).map((file) => file.path)));
      },
      (err) => current && setProblem(problemOf(err)),
    );
    return () => {
      current = false;
    };
  }, [url, head, attempt]);

  useEffect(() => {
    const el = root.current;
    if (!el) return;
    const watch = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    watch.observe(el);
    return () => watch.disconnect();
  }, []);

  const wanted = filter.trim().toLowerCase();
  const shown = files?.filter((file) => file.path.toLowerCase().includes(wanted)) ?? [];
  const allOpen = shown.length > 0 && shown.every((file) => open?.has(file.path));
  const drafts = review.comments.length;

  const visibleFindings = useMemo(
    () => (showDismissed ? aiReview.findings : aiReview.findings.filter((item) => item.status !== "dismissed")),
    [aiReview.findings, showDismissed],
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
  const refreshPullRef = useRef(it.refresh);
  refreshPullRef.current = it.refresh;
  const findingActions = useMemo<ReviewFindingActions>(
    () => ({
      onDismiss: (id) => void reviewLatest.current.dismissFinding(id),
      onReopen: (id) => void reviewLatest.current.reopenFinding(id),
      onFix: threadId ? (id) => void reviewLatest.current.fixFinding(id) : undefined,
      onPostToPr: (id) =>
        void reviewLatest.current.postFindingToPr(id, url).then((res) => {
          if (res) void refreshPullRef.current(true);
        }),
      busyId: aiReview.busyId,
    }),
    [aiReview.busyId, threadId, url],
  );

  useEffect(() => () => {
    if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
  }, []);

  const revealPendingFinding = useCallback(() => {
    const pending = pendingFocusRef.current;
    const container = root.current;
    if (!pending || !container) return;
    const el = container.querySelector<HTMLElement>(`[data-ai-finding="${CSS.escape(pending.id)}"]`);
    if (el) {
      pendingFocusRef.current = null;
      el.scrollIntoView({ block: "center" });
      el.focus({ preventScroll: true });
      return;
    }
    if (pending.tries === 0) {
      const row = Array.from(container.querySelectorAll<HTMLElement>("[data-pull-file]")).find(
        (node) => normalizePath(node.dataset.pullFile ?? "") === pending.file,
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
      const matched = files?.find((item) => normalizePath(item.path) === norm)?.path ?? target.file;
      if (filter.trim() && !shown.some((item) => normalizePath(item.path) === norm)) setFilter("");
      setOpen((prev) => (prev?.has(matched) ? prev : new Set(prev).add(matched)));
      if (focusTimerRef.current !== null) window.clearTimeout(focusTimerRef.current);
      pendingFocusRef.current = { id: target.id, file: norm, tries: 0 };
      focusTimerRef.current = window.setTimeout(revealPendingFinding, 30);
    },
    [files, shown, filter, revealPendingFinding],
  );

  // Disabling the run button while reviewing blurs it to document.body; restore panel focus so [/] work right away.
  const runReviewAndFocus = useCallback(async () => {
    await reviewLatest.current.runReview();
    if (!document.activeElement || document.activeElement === document.body || document.activeElement === document.documentElement) {
      root.current?.focus({ preventScroll: true });
    }
  }, []);

  return (
    <div
      ref={root}
      tabIndex={-1}
      data-pull-files="true"
      onKeyDown={(e) => {
        if (e.metaKey || e.ctrlKey || e.altKey || isTypingTarget(e.target) || aiReview.openFindings.length === 0) return;
        if (e.key === "]") {
          e.preventDefault();
          stepToFinding(1);
        } else if (e.key === "[") {
          e.preventDefault();
          stepToFinding(-1);
        }
      }}
      className="space-y-2.5 focus:outline-none"
    >
      {problem && !files ? (
        <ProblemNote problem={problem} onRetry={() => setAttempt(attempt + 1)} />
      ) : !files ? (
        <p role="status" className="py-10 text-center text-[var(--fg-muted)]">
          Reading the changes…
        </p>
      ) : (
        <>
          <div className="flex min-h-7 flex-wrap items-center gap-1">
            <span className="mr-auto tabular-nums text-[var(--fg-muted)]">
              {count(pull.changed_files, "file")} <LineCounts added={pull.additions} removed={pull.deletions} />
            </span>
            {width >= SPLIT_WIDTH && (
              <Tooltip label="Old and new side by side" side="bottom">
                <button
                  type="button"
                  aria-pressed={wantSplit}
                  onClick={() => {
                    localStorage.setItem(SPLIT_KEY, wantSplit ? "off" : "on");
                    setWantSplit(!wantSplit);
                  }}
                  className="nb-tool-btn"
                >
                  <Columns2 className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            )}
            {shown.length > 1 && (
              <Tooltip label={allOpen ? "Close all files" : "Open all files"} side="bottom">
                <button type="button" onClick={() => setOpen(new Set(allOpen ? [] : shown.map((file) => file.path)))} className="nb-tool-btn">
                  {allOpen ? <ChevronsDownUp className="h-3.5 w-3.5" /> : <ChevronsUpDown className="h-3.5 w-3.5" />}
                </button>
              </Tooltip>
            )}
            {drafts === 0 && !pull.is_mine && pull.stage === "open" && (
              <button type="button" data-pull-review="true" aria-haspopup="dialog" onClick={() => setFinishing(true)} className={PRIMARY}>
                Review
              </button>
            )}
          </div>
          {files.length > 8 && (
            <label className="flex h-8 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 focus-within:border-[var(--accent)] touch:h-11">
              <Search aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
              <input
                aria-label="Filter changed files"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Filter by name"
                className="min-w-0 flex-1 bg-transparent placeholder:text-[var(--fg-subtle)] focus:outline-none"
              />
            </label>
          )}
          <CodeReviewBar
            mode="pr"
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
          {shown.length === 0 && <p className="py-8 text-center text-[var(--fg-muted)]">{wanted ? `No changed file is called “${filter.trim()}”.` : "It changes no files."}</p>}
          <ul className="space-y-2">
            {shown.map((file) => {
              const normPath = normalizePath(file.path);
              return (
                <FileRow
                  key={file.path}
                  it={it}
                  url={url}
                  file={file}
                  allThreads={pull.threads}
                  drafts={review.comments}
                  actions={review.actions}
                  aiFindings={findingsByPath.get(normPath) ?? NO_FINDINGS}
                  activeFindingId={activeFindingFile === normPath ? activeFinding?.id ?? null : null}
                  findingActions={findingActions}
                  open={open?.has(file.path) ?? false}
                  split={wantSplit && width >= SPLIT_WIDTH}
                  onToggle={() =>
                    setOpen((prev) => {
                      const next = new Set(prev);
                      if (!next.delete(file.path)) next.add(file.path);
                      return next;
                    })
                  }
                />
              );
            })}
          </ul>
          {pull.changed_files > files.length && (
            <p className="py-2 text-center text-[var(--fg-muted)]">
              These are the first {files.length.toLocaleString()} files.{" "}
              <a href={filesAt(url)} target="_blank" rel="noopener noreferrer" className="text-[var(--accent)] hover:underline">
                See all of them on {siteOf(url)}
              </a>
            </p>
          )}
        </>
      )}
      {drafts > 0 && files && (
        <div role="region" aria-label="Your review" data-pull-review-bar="true" className="nb-glass-popover sticky bottom-0 z-20 flex items-center gap-2 rounded-xl px-3 py-2">
          <span className="min-w-0 flex-1 truncate font-medium">{count(drafts, "comment")} not sent yet</span>
          <button type="button" onClick={review.clear} className={QUIET}>
            Delete all
          </button>
          <button type="button" data-pull-review="true" aria-haspopup="dialog" onClick={() => setFinishing(true)} className={PRIMARY}>
            Finish
          </button>
        </div>
      )}
      {finishing && files && (
        <ReviewDialog it={it} pull={pull} files={files} head={readAt} review={review} onSendToChat={onSendToChat} onClose={() => setFinishing(false)} />
      )}
    </div>
  );
}

function FileRow({
  it,
  url,
  file,
  allThreads,
  drafts,
  actions,
  aiFindings,
  activeFindingId,
  findingActions,
  open,
  split,
  onToggle,
}: {
  it: Pull;
  url: string;
  file: DiffFileEntry;
  allThreads: CommentThread[];
  drafts: ReviewComment[];
  actions: CommentActions;
  aiFindings: ReviewFinding[];
  activeFindingId: string | null;
  findingActions: ReviewFindingActions;
  open: boolean;
  split: boolean;
  onToggle: () => void;
}) {
  const status = statusOf(file);
  const slash = file.path.lastIndexOf("/") + 1;
  const mine = useMemo(() => drafts.filter((comment) => comment.path === file.path), [drafts, file.path]);
  const threads = useMemo(() => allThreads.filter((thread) => thread.path === file.path), [allThreads, file.path]);
  const { placed, loose, placedAiCount, looseAi } = useMemo(() => {
    const placed = new Map<string, CommentThread[]>();
    const loose: CommentThread[] = [];
    const looseAi: ReviewFinding[] = [];
    let placedAiCount = 0;
    if (threads.length === 0 && aiFindings.length === 0) return { placed, loose, placedAiCount, looseAi };
    const { lines, newOf } = file.truncated && !file.patch ? { lines: new Map<string, string>(), newOf: new Map<number, number>() } : linesOf(file);
    for (const thread of threads) {
      const { line, old_side } = thread;
      // A line that didn't change is drawn once, under its new number.
      const key = !old_side ? `new:${line}` : lines.has(`old:${line}`) ? `old:${line}` : `new:${newOf.get(line ?? 0)}`;
      if (line && lines.has(key)) placed.set(key, [...(placed.get(key) ?? []), thread]);
      else loose.push(thread);
    }
    for (const finding of aiFindings) {
      if (lines.has(`new:${finding.end_line}`)) placedAiCount += 1;
      else looseAi.push(finding);
    }
    return { placed, loose, placedAiCount, looseAi };
  }, [threads, aiFindings, file]);
  const between = useCallback(
    (line: number, side: "new" | "old") => {
      const here = placed.get(`${side}:${line}`);
      const hereAi = side === "new" ? findingsForLine(aiFindings, file.path, line) : [];
      if (!here && hereAi.length === 0) return undefined;
      return (
        <div className="space-y-1.5">
          {here?.map((thread) => <ThreadCard key={thread.id} it={it} thread={thread} inCode />)}
          {hereAi.map((finding) => (
            <ReviewFindingCard
              key={finding.id}
              finding={finding}
              active={finding.id === activeFindingId}
              prUrl={url}
              actions={findingActions}
            />
          ))}
        </div>
      );
    },
    [placed, aiFindings, file.path, it, activeFindingId, url, findingActions],
  );
  const talk = threads.filter((thread) => !thread.resolved).length + mine.length;

  return (
    <li data-pull-file={file.path} className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] [contain-intrinsic-size:auto_34px] [content-visibility:auto]">
      <button
        type="button"
        aria-expanded={open}
        title={file.old_path ? `${file.old_path} → ${file.path}` : file.path}
        onClick={onToggle}
        className="flex h-8 w-full items-center gap-1.5 px-2.5 text-left hover:bg-[var(--surface-hover)] touch:h-11"
      >
        <ChevronRight aria-hidden="true" className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
        <span className="flex min-w-0 flex-1 items-baseline gap-1.5 font-mono text-[11.5px]">
          <span className="max-w-full shrink-0 truncate">{file.path.slice(slash)}</span>
          <span className="min-w-0 truncate text-[10.5px] text-[var(--fg-subtle)]">{file.path.slice(0, slash)}</span>
        </span>
        {aiFindings.length > 0 && <ReviewFindingBadge findings={aiFindings} />}
        {talk > 0 && (
          <span className="flex shrink-0 items-center gap-0.5 tabular-nums text-[11px] text-[var(--accent)]" title={count(talk, "comment")}>
            <MessageSquare aria-hidden="true" className="h-3 w-3" />
            {talk}
          </span>
        )}
        <span className={`shrink-0 text-[10.5px] font-medium ${status.tone}`}>{status.label}</span>
        {!file.binary && (
          <LineCounts added={file.additions} removed={file.deletions} className="text-[10.5px]" />
        )}
      </button>
      {open && (
        <>
          {(loose.length > 0 || looseAi.length > 0) && (
            <div className="space-y-1.5 border-t border-[var(--border)] p-2">
              {loose.map((thread) => (
                <ThreadCard key={thread.id} it={it} thread={thread} />
              ))}
              {looseAi.map((finding) => (
                <ReviewFindingCard
                  key={finding.id}
                  finding={finding}
                  active={finding.id === activeFindingId}
                  prUrl={url}
                  actions={findingActions}
                />
              ))}
            </div>
          )}
          {file.truncated && !file.patch ? (
            <p className="border-t border-[var(--border)] px-3 py-3 text-[12px] text-[var(--fg-muted)]">
              This change is too large to show here.{" "}
              <a href={filesAt(url)} target="_blank" rel="noopener noreferrer" className="inline-flex items-center gap-1 text-[var(--accent)] hover:underline">
                Read it on {siteOf(url)}
                <ExternalLink className="h-3 w-3" />
              </a>
            </p>
          ) : (
            <DiffFileBody
              file={file}
              split={split}
              comments={mine}
              commentActions={actions}
              hunkActions={null}
              busy={it.busy !== ""}
              between={placed.size > 0 || placedAiCount > 0 ? between : undefined}
            />
          )}
        </>
      )}
    </li>
  );
}

const VERDICTS = [
  { id: "comment", label: "Just comment", hint: "Without saying yes or no" },
  { id: "approve", label: "Approve", hint: "It can be merged as it is" },
  { id: "request_changes", label: "Ask for changes", hint: "It shouldn't be merged before they are made" },
] as const;

function ReviewDialog({
  it,
  pull,
  files,
  head,
  review,
  onSendToChat,
  onClose,
}: {
  it: Pull;
  pull: PullRequest;
  files: DiffFileEntry[];
  head: string;
  review: Review;
  onSendToChat: (text: string) => void;
  onClose: () => void;
}) {
  const [verdict, setVerdict] = useState<(typeof VERDICTS)[number]["id"]>("comment");
  const name = useId();
  const busy = it.busy === "review";
  // New commits can change the line a comment was written about. It then goes into the text, with its place.
  const { inCode, moved } = useMemo(() => {
    const known = new Map(files.map((file) => [file.path, linesOf(file).lines]));
    const isThere = ({ path, side, from, quote }: ReviewComment) =>
      quote.split("\n").every((line, i) => known.get(path)?.get(`${side}:${from + i}`)?.replace(/\r$/, "") === line);
    return { inCode: review.comments.filter(isThere), moved: review.comments.filter((comment) => !isThere(comment)) };
  }, [files, review.comments]);
  const body = [review.body.trim(), ...moved.map((comment) => `\`${placeIn(comment)}\`: ${comment.text}`)].filter(Boolean).join("\n\n");
  const ready = verdict === "approve" || body !== "" || (inCode.length > 0 && verdict === "comment");

  const send = async () => {
    const sent = await it.act("review", {
      kind: "review",
      verdict,
      body,
      head,
      comments: inCode.map(({ path, from, to, side, text }) => ({ path, from, line: to, old_side: side === "old", body: text })),
    });
    if (!sent) return;
    review.clear();
    onClose();
  };
  const giveToAgent = () => {
    const items = review.comments.map((comment, i) => `${i + 1}. \`${placeIn(comment)}\`${comment.side === "old" ? " (before the change)" : ""}:\n   ${comment.text.replace(/\n/g, "\n   ")}`);
    onSendToChat([`Please address this on pull request #${pull.number}:`, review.body.trim(), items.join("\n\n")].filter(Boolean).join("\n\n"));
    review.clear();
    onClose();
  };

  return (
    <ActionDialog
      title={`Review #${pull.number}`}
      icon={<MessageSquare className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <>
          {review.comments.length > 0 && (
            <Tooltip label="Put it in your message instead" hint="Only the agent sees it, and nothing is sent to anyone else">
              <button type="button" data-pull-review-agent="true" disabled={busy} onClick={giveToAgent} className={SECONDARY}>
                <Send className="h-3.5 w-3.5" />
                Tell the agent
              </button>
            </Tooltip>
          )}
          <button type="button" data-pull-review-send="true" disabled={busy || !ready} onClick={() => void send()} className={PRIMARY}>
            {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            Send review
          </button>
        </>
      }
    >
      {!pull.is_mine && (
        <fieldset className="space-y-1">
          <legend className="sr-only">Your answer</legend>
          {VERDICTS.map(({ id, label, hint }) => (
            <label key={id} className="flex cursor-pointer items-start gap-2.5 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-hover)]">
              <input type="radio" name={name} value={id} checked={verdict === id} onChange={() => setVerdict(id)} className="mt-1 accent-[var(--accent)]" />
              <span>
                <span className="block font-medium">{label}</span>
                <span className="block text-[11.5px] text-[var(--fg-muted)]">{hint}</span>
              </span>
            </label>
          ))}
        </fieldset>
      )}
      <textarea
        rows={3}
        aria-label="What you think of it"
        value={review.body}
        onChange={(e) => review.setBody(e.target.value)}
        placeholder={review.comments.length ? "Anything to add?" : "What do you think of it?"}
        className={`${FIELD} resize-y`}
      />
      {review.comments.length > 0 && (
        <p className="text-[var(--fg-muted)]">
          {inCode.length > 0 && `${count(inCode.length, "comment")} on the code ${inCode.length === 1 ? "goes" : "go"} with it. `}
          {moved.length > 0 && `${count(moved.length, "comment")} ${moved.length === 1 ? "is" : "are"} about code that has changed since, so ${moved.length === 1 ? "it is" : "they are"} added to the text.`}
        </p>
      )}
      {it.failed?.action === "review" && <Failure>{it.failed.problem.text}</Failure>}
    </ActionDialog>
  );
}
