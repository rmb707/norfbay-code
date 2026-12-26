import { type ReactNode, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeft, CircleDot, ExternalLink, GitPullRequest, GitPullRequestDraft, Loader2, MessageSquare, Search, X } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { useModalDialog } from "../hooks/useModalDialog";
import { integrations, type LinearIssue } from "../integrations";
import { keysHere } from "../shortcuts";
import type { Thread } from "../types";
import { Choice, Group, ListTabs } from "./ListTabs";
import { CHECK_WORDS, Failure, Outside, PRIMARY, ProblemNote, QUIET, SECONDARY } from "./parts";
import { ago, count, problemOf, pullRequests, type HostProblem, type Issue, type ListedRow, type ListTab, type Narrow, siteOf } from "./pulls";

const FILTERS: Record<ListTab, { id: Narrow; label: string }[]> = {
  pulls: [
    { id: "none", label: "All" },
    { id: "mine", label: "Mine" },
    { id: "review_requested", label: "Waits for me" },
    { id: "failing", label: "Failing" },
  ],
  issues: [
    { id: "none", label: "All" },
    { id: "mine", label: "Assigned to me" },
  ],
  linear: [
    { id: "none", label: "All" },
    { id: "mine", label: "Assigned to me" },
  ],
};

type Answer = Awaited<ReturnType<typeof pullRequests.list>>;

/** The open pull requests, issues and Linear tickets of a project. */
export function PullRequestList({
  projectId,
  projectTitle,
  tab: which,
  onShow,
  onOpenThread,
  onConnect,
  onClose,
}: {
  projectId: string;
  projectTitle: string;
  tab: ListTab;
  onShow: (url: string) => void;
  onOpenThread: (thread: Thread, url: string) => void;
  onConnect: () => void;
  onClose: () => void;
}) {
  const [narrow, setNarrow] = useState<Narrow>("none");
  const [words, setWords] = useState("");
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [linearIssues, setLinearIssues] = useState<LinearIssue[] | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [loading, setLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const [at, setAt] = useState(0);
  const [reading, setReading] = useState<ListedRow | LinearIssue | null>(null);
  const [starting, setStarting] = useState("");
  const [failed, setFailed] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const dialogRef = useModalDialog({ onClose: () => (reading ? setReading(null) : onClose()), initialFocusRef: inputRef });
  const text = words.trim();
  const isLinear = which === "linear";
  const rows = answer?.rows ?? [];
  const visibleCount = isLinear ? (linearIssues?.length ?? 0) : rows.length;

  useEffect(() => {
    let current = true;
    setLoading(true);
    const timer = window.setTimeout(
      () => {
        if (which === "linear") {
          integrations.linear
            .issues(text, undefined, narrow === "mine")
            .then(
              (next) => {
                if (!current) return;
                setLinearIssues(next.issues);
                setProblem(null);
                setAt(0);
              },
              (err) => current && setProblem(problemOf(err)),
            )
            .finally(() => current && setLoading(false));
          return;
        }
        pullRequests
          .list(projectId, which, narrow, text)
          .then(
            (next) => {
              if (!current) return;
              setAnswer(next);
              setProblem(null);
              setAt(0);
            },
            (err) => current && setProblem(problemOf(err)),
          )
          .finally(() => current && setLoading(false));
      },
      text ? 250 : 0,
    );
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [projectId, which, narrow, text, attempt]);
  // Another tab has other filters, and its own answers.
  useEffect(() => {
    setNarrow("none");
    setFailed("");
    setAnswer(null);
    setProblem(null);
    setLinearIssues(null);
  }, [which]);
  useEffect(() => {
    if (!reading) inputRef.current?.focus();
  }, [reading]);

  const show = (row: ListedRow) => {
    setFailed("");
    if (row.issue) setReading(row);
    else onShow(row.url);
  };
  const workOn = async (row: ListedRow) => {
    if (starting) return;
    setStarting(row.url);
    setFailed("");
    try {
      onOpenThread((await pullRequests.workOn(projectId, row.url)).thread, row.url);
    } catch (err) {
      setFailed(problemOf(err).text);
      setStarting("");
    }
  };
  const startLinear = async (issue: LinearIssue) => {
    if (starting) return;
    setStarting(issue.id);
    setFailed("");
    try {
      const res = await integrations.linear.startThread(projectId, issue.id);
      onOpenThread(res.thread, res.issue.url || issue.url);
    } catch (err) {
      setFailed(problemOf(err).text);
      setStarting("");
    }
  };
  const move = (step: number) => {
    if (visibleCount === 0) return;
    const next = (at + step + visibleCount) % visibleCount;
    setAt(next);
    const selector = isLinear ? "[data-linear-row]" : "[data-pull-row]";
    listRef.current?.querySelectorAll(selector)[next]?.scrollIntoView({ block: "nearest" });
  };
  const activeDescendant = isLinear
    ? linearIssues?.[at]
      ? `nb-linear-row-${linearIssues[at].identifier}`
      : undefined
    : rows[at]
      ? `nb-pull-row-${rows[at].number}`
      : undefined;

  return createPortal(
    <div
      data-pull-list="true"
      className="nb-overlay flex items-start justify-center px-4 pt-[11vh] touch:px-2 touch:pt-2"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={`Pull requests and issues of ${projectTitle}`}
        tabIndex={-1}
        className="nb-pop nb-glass-popover flex max-h-[min(640px,78%)] w-full max-w-2xl flex-col overflow-hidden rounded-2xl text-[12.5px] text-[var(--fg)] focus:outline-none touch:max-h-[calc(100%-8px)]"
      >
        {reading && "identifier" in reading ? (
          <IssueView
            title={reading.title}
            name={reading.identifier}
            facts={linearFacts(reading)}
            url={reading.url}
            starting={starting !== ""}
            failed={failed}
            onBack={() => setReading(null)}
            onWorkOn={() => void startLinear(reading)}
          >
            {reading.description.trim() ? <Outside>{reading.description}</Outside> : <p className="text-[var(--fg-muted)]">It has no description.</p>}
          </IssueView>
        ) : reading ? (
          <ListedIssue
            row={reading}
            starting={starting !== ""}
            failed={failed}
            onBack={() => setReading(null)}
            onWorkOn={() => void workOn(reading)}
          />
        ) : (
          <>
            <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-4 py-3 touch:py-1.5 touch:pr-2">
              {loading ? (
                <Loader2 className="h-4 w-4 shrink-0 animate-spin text-[var(--accent)]" aria-label="Searching" />
              ) : (
                <Search className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" aria-hidden="true" />
              )}
              <input
                ref={inputRef}
                value={words}
                onChange={(e) => setWords(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) return;
                  if (e.key === "ArrowDown") move(1);
                  else if (e.key === "ArrowUp") move(-1);
                  else if (e.key === "Enter" && !loading) {
                    if (isLinear && linearIssues?.[at]) {
                      if (e.metaKey || e.ctrlKey) void startLinear(linearIssues[at]);
                      else setReading(linearIssues[at]);
                    } else if (!isLinear && rows[at]) {
                      if (e.metaKey || e.ctrlKey) void workOn(rows[at]);
                      else show(rows[at]);
                    } else return;
                  } else return;
                  e.preventDefault();
                }}
                role="combobox"
                aria-label={`Search ${which === "pulls" ? "pull requests" : which === "linear" ? "Linear issues" : "issues"}`}
                aria-expanded={visibleCount > 0}
                aria-controls="nb-pull-rows"
                aria-activedescendant={activeDescendant}
                autoComplete="off"
                spellCheck={false}
                placeholder={isLinear ? "Search Linear issues" : "Search by words or number"}
                className="min-w-0 flex-1 bg-transparent text-[14px] placeholder-[var(--fg-subtle)] focus:outline-none"
              />
              <Tooltip label="Close" shortcut="Esc" side="bottom">
                <button type="button" onClick={onClose} className="nb-tool-btn">
                  <X className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            </div>

            <div className="flex flex-wrap items-center gap-2 border-b border-[var(--border)] px-3.5 py-2 text-[11.5px] touch:py-1 touch:text-[13px]">
              <ListTabs at={which} projectId={projectId} />
              <Group label="Which ones">
                {FILTERS[which].map(({ id, label }) => (
                  <Choice key={id} pressed={narrow === id} onClick={() => setNarrow(id)}>
                    {label}
                  </Choice>
                ))}
              </Group>
            </div>

            {failed && (
              <div className="px-3 pt-3">
                <Failure>{failed}</Failure>
              </div>
            )}
            <div className="min-h-[200px] flex-1 overflow-y-auto p-2">
              {problem ? (
                <ProblemNote problem={problem} busy={loading} onRetry={() => setAttempt(attempt + 1)} onConnect={onConnect} />
              ) : isLinear ? (
                !linearIssues ? (
                  <p role="status" className="py-14 text-center text-[var(--fg-muted)]">
                    Asking Linear…
                  </p>
                ) : linearIssues.length === 0 ? (
                  <div data-pull-list-empty="true" className="px-6 py-14 text-center">
                    <p className="text-[13px] font-medium">
                      {text ? `Nothing matches “${text}”` : narrow === "mine" ? "No Linear issues assigned to you" : "No Linear issues found"}
                    </p>
                  </div>
                ) : (
                  <div
                    ref={listRef}
                    id="nb-pull-rows"
                    role="listbox"
                    aria-label="Linear issues"
                    className={`space-y-0.5 transition-opacity ${loading ? "opacity-65" : ""}`}
                  >
                    {linearIssues.map((issue, i) => (
                      <LinearRow
                        key={issue.id}
                        issue={issue}
                        active={i === at}
                        starting={starting === issue.id}
                        onPoint={() => i !== at && setAt(i)}
                        onShow={() => setReading(issue)}
                        onStart={() => void startLinear(issue)}
                      />
                    ))}
                  </div>
                )
              ) : !answer ? (
                <p role="status" className="py-14 text-center text-[var(--fg-muted)]">
                  Asking…
                </p>
              ) : rows.length === 0 ? (
                <div data-pull-list-empty="true" className="px-6 py-14 text-center">
                  <p className="text-[13px] font-medium">
                    {text ? `Nothing open matches “${text}”` : which === "pulls" ? "No open pull requests" : "No open issues"}
                    {narrow !== "none" && !text && " here"}
                  </p>
                  <p className="mt-1 text-[12px] text-[var(--fg-subtle)]">Looked in {answer.repository}.</p>
                </div>
              ) : (
                <div ref={listRef} id="nb-pull-rows" role="listbox" aria-label={which === "pulls" ? "Pull requests" : "Issues"} className={`space-y-0.5 transition-opacity ${loading ? "opacity-65" : ""}`}>
                  {rows.map((row, i) => (
                    <Row
                      key={row.url}
                      row={row}
                      active={i === at}
                      starting={starting === row.url}
                      onPoint={() => i !== at && setAt(i)}
                      onShow={() => show(row)}
                      onWorkOn={() => void workOn(row)}
                    />
                  ))}
                </div>
              )}
            </div>

            <div className="flex gap-3 border-t border-[var(--border)] px-4 py-2 text-[10.5px] text-[var(--fg-subtle)] touch:hidden">
              <span>↑↓ Choose</span>
              <span>↵ Read it</span>
              <span>{keysHere("⌘↵")} Work on this</span>
              {!isLinear && answer && (
                <span className="ml-auto truncate">
                  {answer.repository}
                  {answer.account && ` as ${answer.account}`}
                </span>
              )}
            </div>
          </>
        )}
      </div>
    </div>,
    document.body,
  );
}

const linearFacts = (issue: LinearIssue) => [issue.state.name, issue.team.name, issue.assignee || "Nobody", ago(issue.updated_at)].join(" · ");

function LinearRow({
  issue,
  active,
  starting,
  onPoint,
  onShow,
  onStart,
}: {
  issue: LinearIssue;
  active: boolean;
  starting: boolean;
  onPoint: () => void;
  onShow: () => void;
  onStart: () => void;
}) {
  return (
    <div
      id={`nb-linear-row-${issue.identifier}`}
      role="option"
      aria-selected={active}
      data-linear-row={issue.identifier}
      onMouseMove={onPoint}
      onClick={onShow}
      className={`flex cursor-pointer items-center gap-2.5 rounded-xl px-3 py-2 touch:min-h-14 ${active ? "bg-[var(--surface-active)]" : ""}`}
    >
      <CircleDot aria-hidden="true" className="h-4 w-4 shrink-0 text-[var(--accent)]" />
      <div className="min-w-0 flex-1">
        <p className="flex min-w-0 items-center gap-1.5">
          <span dir="auto" className="truncate text-[13px] font-medium">
            {issue.title}
          </span>
        </p>
        <p className="truncate text-[11.5px] tabular-nums text-[var(--fg-subtle)]">{`${issue.identifier} · ${linearFacts(issue)}`}</p>
      </div>
      <button
        type="button"
        tabIndex={-1}
        data-linear-start={issue.identifier}
        disabled={starting}
        onClick={(e) => {
          e.stopPropagation();
          onStart();
        }}
        className={`${SECONDARY} max-sm:hidden ${active || starting ? "" : "not-touch:invisible"}`}
      >
        {starting && <Loader2 className="h-3 w-3 animate-spin" />}
        Work on this
      </button>
    </div>
  );
}

const REVIEW_WORDS = { approved: "approved", changes_requested: "changes requested", review_required: "needs a review" };

function Row({
  row,
  active,
  starting,
  onPoint,
  onShow,
  onWorkOn,
}: {
  row: ListedRow;
  active: boolean;
  starting: boolean;
  onPoint: () => void;
  onShow: () => void;
  onWorkOn: () => void;
}) {
  const Icon = row.issue ? CircleDot : row.draft ? GitPullRequestDraft : GitPullRequest;
  const check = row.checks && CHECK_WORDS[row.checks];
  const facts = [`#${row.number}`, row.author, ago(row.updated_at), row.draft && "draft", row.review && REVIEW_WORDS[row.review]].filter(Boolean).join(" · ");
  return (
    <div
      id={`nb-pull-row-${row.number}`}
      role="option"
      aria-selected={active}
      data-pull-row={row.number}
      onMouseMove={onPoint}
      onClick={onShow}
      className={`flex cursor-pointer items-center gap-2.5 rounded-xl px-3 py-2 touch:min-h-14 ${active ? "bg-[var(--surface-active)]" : ""}`}
    >
      <Icon aria-hidden="true" className={`h-4 w-4 shrink-0 ${row.draft ? "text-[var(--fg-subtle)]" : "text-[var(--success)]"}`} />
      <div className="min-w-0 flex-1">
        <p className="flex min-w-0 items-center gap-1.5">
          <span dir="auto" className="truncate text-[13px] font-medium">
            {row.title}
          </span>
          {check && row.checks !== "passed" && (
            <span className={`shrink-0 text-[11px] font-medium ${check.tone}`}>{row.checks === "failed" ? "Checks failed" : "Checks running"}</span>
          )}
        </p>
        <p className="flex min-w-0 items-center gap-2 text-[11.5px] tabular-nums text-[var(--fg-subtle)]">
          <span className="truncate">{facts}</span>
          {row.comments > 0 && (
            <span className="inline-flex shrink-0 items-center gap-0.5" title={count(row.comments, "comment")}>
              <MessageSquare aria-hidden="true" className="h-3 w-3" />
              {row.comments}
            </span>
          )}
          {row.labels.slice(0, 3).map((label) => (
            <span key={label} className="max-w-28 shrink-0 truncate rounded-full border border-[var(--border)] px-1.5 text-[10.5px] max-sm:hidden">
              {label}
            </span>
          ))}
        </p>
      </div>
      <button
        type="button"
        tabIndex={-1}
        data-pull-work-on={row.number}
        disabled={starting}
        onClick={(e) => {
          e.stopPropagation();
          onWorkOn();
        }}
        className={`${SECONDARY} max-sm:hidden ${active || starting ? "" : "not-touch:invisible"}`}
      >
        {starting && <Loader2 className="h-3 w-3 animate-spin" />}
        Work on this
      </button>
    </div>
  );
}

function ListedIssue({ row, starting, failed, onBack, onWorkOn }: { row: ListedRow; starting: boolean; failed: string; onBack: () => void; onWorkOn: () => void }) {
  const [issue, setIssue] = useState<Issue | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let current = true;
    setProblem(null);
    pullRequests.issue(row.url).then(
      (next) => current && setIssue(next),
      (err) => current && setProblem(problemOf(err)),
    );
    return () => {
      current = false;
    };
  }, [row.url, attempt]);
  const facts = `${row.author}${issue ? `, ${ago(issue.created_at)}` : ""}${row.labels.length > 0 ? ` · ${row.labels.join(", ")}` : ""}`;
  return (
    <IssueView title={row.title} name={`#${row.number}`} facts={facts} url={row.url} starting={starting} failed={failed} onBack={onBack} onWorkOn={onWorkOn}>
      {problem ? (
        <ProblemNote problem={problem} onRetry={() => setAttempt(attempt + 1)} />
      ) : !issue ? (
        <p role="status" className="py-14 text-center text-[var(--fg-muted)]">
          Asking {siteOf(row.url)}…
        </p>
      ) : (
        <>
          {issue.body.trim() ? <Outside>{issue.body}</Outside> : <p className="text-[var(--fg-muted)]">It has no description.</p>}
          {issue.older_comments > 0 && <p className="text-[var(--fg-muted)]">{count(issue.older_comments, "older comment")} on {siteOf(row.url)}.</p>}
          {issue.comments.map((comment) => (
            <article key={comment.id} className="border-t border-[var(--border)] pt-3">
              <p className="mb-1 text-[12px] text-[var(--fg-muted)]">
                <span className="font-semibold text-[var(--fg)]">{comment.author}</span> {ago(comment.created_at)}
              </p>
              <Outside>{comment.body}</Outside>
            </article>
          ))}
        </>
      )}
    </IssueView>
  );
}

function IssueView({ title, name, facts, url, starting, failed, onBack, onWorkOn, children }: {
  title: string;
  /** How people call it: `#7` or `ENG-7`. */
  name: string;
  facts: string;
  url: string;
  starting: boolean;
  failed: string;
  onBack: () => void;
  onWorkOn: () => void;
  children: ReactNode;
}) {
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => button.current?.focus(), []);
  return (
    <>
      <header className="flex items-start gap-2 border-b border-[var(--border)] px-3 py-3">
        <Tooltip label="Back to the list" shortcut="Esc" side="bottom">
          <button type="button" onClick={onBack} className="nb-tool-btn">
            <ArrowLeft className="h-4 w-4" />
          </button>
        </Tooltip>
        <div className="min-w-0 flex-1 pt-0.5">
          <h2 dir="auto" className="text-[15px] font-semibold leading-snug [overflow-wrap:anywhere]">
            {title} <span className="font-normal tabular-nums text-[var(--fg-subtle)]">{name}</span>
          </h2>
          <p className="mt-0.5 text-[12px] text-[var(--fg-muted)]">{facts}</p>
        </div>
      </header>
      <div className="min-h-[200px] flex-1 space-y-4 overflow-y-auto px-4 py-3">{children}</div>
      {failed && (
        <div className="px-3 pb-2">
          <Failure>{failed}</Failure>
        </div>
      )}
      <footer className="flex items-center justify-end gap-2 border-t border-[var(--border)] px-4 py-3">
        <a href={url} target="_blank" rel="noopener noreferrer" className={`${QUIET} mr-auto`}>
          <ExternalLink className="h-3.5 w-3.5" />
          Open {name.startsWith("#") ? `on ${siteOf(url)}` : "in Linear"}
        </a>
        <button ref={button} type="button" data-pull-work-on={name.replace("#", "")} disabled={starting} onClick={onWorkOn} className={PRIMARY}>
          {starting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          Work on this
        </button>
      </footer>
    </>
  );
}
