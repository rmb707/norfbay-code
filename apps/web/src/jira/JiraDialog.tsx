import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeft, CircleCheck, CircleDashed, CircleDot, ExternalLink, Loader2, Plus, Search, X } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { useModalDialog } from "../hooks/useModalDialog";
import { Failure, FIELD, Outside, PRIMARY, ProblemNote, QUIET, SECONDARY, SectionTitle, WriteBox } from "../pulls/parts";
import { Choice, Group, ListTabs } from "../pulls/ListTabs";
import { ago, count, type HostProblem, problemOf } from "../pulls/pulls";
import { keysHere } from "../shortcuts";
import type { Thread } from "../types";
import { fromWiki, jira, type JiraAction, type JiraIssue, type JiraNarrow, type JiraPlace, type JiraRow } from "./jira";

const NARROW: { id: JiraNarrow; label: string }[] = [
  { id: "open", label: "Open" },
  { id: "mine", label: "Assigned to me" },
  { id: "done", label: "Done" },
];
const STAGES = {
  waiting: { icon: CircleDashed, tone: "text-[var(--fg-subtle)]" },
  started: { icon: CircleDot, tone: "text-[var(--accent)]" },
  done: { icon: CircleCheck, tone: "text-[var(--success)]" },
};

/** The Jira issues of a project. Before that, which project there it is. */
export function JiraDialog({ projectId, projectTitle, onOpenThread, onConnect, onClose }: {
  projectId: string;
  projectTitle: string;
  onOpenThread: (thread: Thread) => void;
  /** To where Jira is connected. */
  onConnect: () => void;
  onClose: () => void;
}) {
  const [place, setPlace] = useState<JiraPlace | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [view, setView] = useState<"list" | "project" | "new">("list");
  const [reading, setReading] = useState<string | null>(null);
  const [starting, setStarting] = useState("");
  const [failed, setFailed] = useState("");
  const back = reading ? () => setReading(null) : view !== "list" && place?.project ? () => setView("list") : null;
  const dialogRef = useModalDialog({ onClose: () => (back ?? onClose)() });

  const load = () => {
    setProblem(null);
    jira.of(projectId).then(setPlace, (e) => setProblem(problemOf(e)));
  };
  useEffect(load, [projectId]);

  const workOn = async (key: string) => {
    if (starting) return;
    setStarting(key);
    setFailed("");
    try {
      onOpenThread((await jira.workOn(projectId, key)).thread);
    } catch (e) {
      setFailed(problemOf(e).text);
      setStarting("");
    }
  };

  let title = "Jira";
  let body: ReactNode;
  const isList = !!place?.account?.enabled && !!place.project && view === "list" && !reading;
  if (problem) body = <ProblemNote problem={problem} onRetry={load} />;
  else if (!place) body = <Waiting>Looking for your account…</Waiting>;
  else if (!place.account?.enabled) {
    const text = place.account ? "Jira is switched off." : "Jira isn’t connected yet.";
    body = <ProblemNote problem={{ text, kind: "signed_out", retryAt: null, command: null }} onConnect={onConnect} />;
  } else if (!place.project || view === "project") {
    title = `Which Jira project is ${projectTitle}?`;
    body = (
      <ChooseProject
        now={place.project}
        onChoose={async (key) => {
          setPlace(await jira.choose(projectId, key));
          setView("list");
        }}
      />
    );
  } else if (view === "new") {
    title = `New issue in ${place.project}`;
    body = (
      <NewIssue
        projectId={projectId}
        onMade={(key) => {
          setView("list");
          setReading(key);
        }}
      />
    );
  } else if (reading) {
    title = reading;
    body = <IssueView key={reading} issueKey={reading} starting={!!starting} failed={failed} onRead={setReading} onWorkOn={() => void workOn(reading)} />;
  } else {
    title = `${place.project} in Jira`;
    body = <List projectId={projectId} project={place.project} starting={starting} failed={failed} onRead={setReading} onWorkOn={(key) => void workOn(key)} onConnect={onConnect} onNew={() => setView("new")} onChange={() => setView("project")} onClose={onClose} />;
  }

  return createPortal(
    <div
      data-jira="true"
      className="nb-overlay flex items-start justify-center px-4 pt-[11vh] touch:px-2 touch:pt-2"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        className="nb-pop nb-glass-popover flex max-h-[min(640px,78%)] w-full max-w-2xl flex-col overflow-hidden rounded-2xl text-[12.5px] text-[var(--fg)] focus:outline-none touch:max-h-[calc(100%-1rem)]"
      >
        {!isList && <header className="flex items-center gap-2 border-b border-[var(--border)] px-3 py-2">
          {back && (
            <Tooltip label="Back" shortcut="Esc" side="bottom">
              <button type="button" aria-label="Back" onClick={back} className="nb-tool-btn">
                <ArrowLeft className="h-4 w-4" />
              </button>
            </Tooltip>
          )}
          <h2 className="min-w-0 flex-1 truncate px-1 text-[13.5px] font-semibold">{title}</h2>
          <Close onClose={onClose} />
        </header>}
        {!isList && !back && (
          <div className="border-b border-[var(--border)] px-3.5 py-2 text-[11.5px] touch:py-1 touch:text-[13px]">
            <ListTabs at="jira" projectId={projectId} />
          </div>
        )}
        {body}
      </div>
    </div>,
    document.body,
  );
}

const Close = ({ onClose }: { onClose: () => void }) => (
  <Tooltip label="Close" shortcut="Esc" side="bottom">
    <button type="button" aria-label="Close" onClick={onClose} className="nb-tool-btn">
      <X className="h-3.5 w-3.5" />
    </button>
  </Tooltip>
);

const Waiting = ({ children }: { children: string }) => (
  <p role="status" className="py-14 text-center text-[var(--fg-muted)]">
    {children}
  </p>
);

function ChooseProject({ now, onChoose }: { now: string | null; onChoose: (key: string | null) => Promise<void> }) {
  const [words, setWords] = useState("");
  const [found, setFound] = useState<{ key: string; name: string }[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    const timer = window.setTimeout(
      () =>
        jira.projects(words.trim()).then(
          ({ projects }) => {
            if (!current) return;
            setFound(projects);
            setError("");
          },
          (e) => current && setError(problemOf(e).text),
        ),
      words ? 250 : 0,
    );
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [words]);
  return (
    <>
      <SearchLine value={words} onChange={setWords} label="Search Jira projects" />
      {error && <div className="px-3 pt-3"><Failure>{error}</Failure></div>}
      <div className="min-h-[200px] flex-1 overflow-y-auto p-2">
        {!found ? (
          !error && <Waiting>Asking Jira…</Waiting>
        ) : found.length === 0 ? (
          <Waiting>{words ? "No project matches" : "This account sees no projects."}</Waiting>
        ) : (
          found.map(({ key, name }) => (
            <button key={key} type="button" data-jira-project={key} aria-current={key === now} onClick={() => void onChoose(key).catch((e) => setError(problemOf(e).text))} className="nb-menu-row">
              <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">{name}</span>
              <span className="shrink-0 text-[11.5px] text-[var(--fg-subtle)]">{key}</span>
            </button>
          ))
        )}
        {now && !words && (
          <button type="button" onClick={() => void onChoose(null).catch((e) => setError(problemOf(e).text))} className="nb-menu-row">
            No Jira project
          </button>
        )}
      </div>
    </>
  );
}

function NewIssue({ projectId, onMade }: { projectId: string; onMade: (key: string) => void }) {
  const [kinds, setKinds] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    jira.kinds(projectId).then(({ kinds }) => setKinds(kinds), (e) => setError(problemOf(e).text));
  }, [projectId]);
  const submit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const get = (name: string) => String(data.get(name) ?? "").trim();
    setBusy(true);
    setError("");
    try {
      onMade((await jira.create(projectId, { title: get("title"), description: get("description"), kind: get("kind") })).key);
    } catch (err) {
      setError(problemOf(err).text);
      setBusy(false);
    }
  };
  return (
    <form data-jira-create="true" onSubmit={submit} className="space-y-3 overflow-y-auto px-4 py-4">
      <input name="title" required autoFocus aria-label="Title" placeholder="Title" className={FIELD} />
      <textarea name="description" rows={6} aria-label="Description" placeholder="Description" className={`${FIELD} resize-y`} />
      {error && <Failure>{error}</Failure>}
      <div className="flex items-center justify-between gap-2">
        <select name="kind" aria-label="Type" key={kinds?.length} defaultValue={kinds?.find((kind) => kind === "Task")} disabled={!kinds?.length} className={`${FIELD} !w-auto`}>
          {kinds?.map((kind) => <option key={kind}>{kind}</option>)}
        </select>
        <button type="submit" disabled={busy || !kinds} className={PRIMARY}>
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          Create issue
        </button>
      </div>
    </form>
  );
}

function SearchLine({ value, onChange, label, onKeyDown, children }: { value: string; onChange: (value: string) => void; label: string; onKeyDown?: (e: React.KeyboardEvent) => void; children?: ReactNode }) {
  return (
    <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-4 py-2.5">
      <Search aria-hidden="true" className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" />
      <input
        autoFocus
        value={value}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={onKeyDown}
        aria-label={label}
        placeholder={label}
        autoComplete="off"
        spellCheck={false}
        className="min-w-0 flex-1 bg-transparent text-[14px] placeholder-[var(--fg-subtle)] focus:outline-none"
      />
      {children}
    </div>
  );
}

function List({ projectId, project, starting, failed, onRead, onWorkOn, onConnect, onNew, onChange, onClose }: {
  projectId: string;
  project: string;
  starting: string;
  failed: string;
  onRead: (key: string) => void;
  onWorkOn: (key: string) => void;
  onConnect: () => void;
  onNew: () => void;
  onChange: () => void;
  onClose: () => void;
}) {
  const [narrow, setNarrow] = useState<JiraNarrow>("open");
  const [words, setWords] = useState("");
  const [rows, setRows] = useState<JiraRow[] | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [at, setAt] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const text = words.trim();
  useEffect(() => {
    let current = true;
    const timer = window.setTimeout(
      () =>
        jira.list(projectId, narrow, text).then(
          (next) => {
            if (!current) return;
            setRows(next.rows);
            setProblem(null);
            setAt(0);
          },
          (e) => current && setProblem(problemOf(e)),
        ),
      text ? 250 : 0,
    );
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [projectId, narrow, text, attempt]);
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!rows?.length || e.nativeEvent.isComposing) return;
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (step) {
      const next = (at + step + rows.length) % rows.length;
      setAt(next);
      listRef.current?.children[next]?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") (e.metaKey || e.ctrlKey ? onWorkOn : onRead)(rows[at].key);
    else return;
    e.preventDefault();
  };
  return (
    <>
      <SearchLine value={words} onChange={setWords} label="Search by words or key" onKeyDown={onKeyDown}>
        <Close onClose={onClose} />
      </SearchLine>
      <div className="flex flex-wrap items-center gap-2 border-b border-[var(--border)] px-3.5 py-2 text-[11.5px] touch:py-1 touch:text-[13px]">
        <ListTabs at="jira" projectId={projectId} />
        <Group label="Which ones">
          {NARROW.map(({ id, label }) => (
            <Choice
              key={id}
              pressed={narrow === id}
              onClick={() => {
                setNarrow(id);
                setRows(null);
              }}
            >
              {label}
            </Choice>
          ))}
        </Group>
        <button type="button" data-jira-new="true" onClick={onNew} className={`${QUIET} ml-auto`}>
          <Plus className="h-3.5 w-3.5" />
          New issue
        </button>
      </div>
      {failed && <div className="px-3 pt-3"><Failure>{failed}</Failure></div>}
      <div className="min-h-[200px] flex-1 overflow-y-auto p-2">
        {problem ? (
          <ProblemNote problem={problem} onRetry={() => setAttempt(attempt + 1)} onConnect={onConnect} />
        ) : !rows ? (
          <Waiting>Asking Jira…</Waiting>
        ) : rows.length === 0 ? (
          <Waiting>{text ? `Nothing matches “${text}”` : "No issues here"}</Waiting>
        ) : (
          <div ref={listRef} role="listbox" aria-label="Issues" className="space-y-0.5">
            {rows.map((row, i) => {
              const { icon: Icon, tone } = STAGES[row.stage];
              return (
                <div
                  key={row.key}
                  role="option"
                  aria-selected={i === at}
                  data-jira-row={row.key}
                  onMouseMove={() => i !== at && setAt(i)}
                  onClick={() => onRead(row.key)}
                  className={`flex cursor-pointer items-center gap-2.5 rounded-xl px-3 py-2 touch:min-h-14 ${i === at ? "bg-[var(--surface-active)]" : ""}`}
                >
                  <Icon aria-hidden="true" className={`h-4 w-4 shrink-0 ${tone}`} />
                  <div className="min-w-0 flex-1">
                    <p dir="auto" className="truncate text-[13px] font-medium">{row.title}</p>
                    <p className="truncate text-[11.5px] text-[var(--fg-subtle)]">
                      {[row.key, row.status, row.assignee || "Nobody", ago(row.updated_at)].join(" · ")}
                    </p>
                  </div>
                  <button
                    type="button"
                    tabIndex={-1}
                    data-jira-work-on={row.key}
                    disabled={!!starting}
                    onClick={(e) => {
                      e.stopPropagation();
                      onWorkOn(row.key);
                    }}
                    className={`${SECONDARY} max-sm:hidden ${i === at || starting === row.key ? "" : "not-touch:invisible"}`}
                  >
                    {starting === row.key && <Loader2 className="h-3 w-3 animate-spin" />}
                    Work on this
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>
      <div className="flex items-center gap-3 border-t border-[var(--border)] px-4 py-1 text-[10.5px] text-[var(--fg-subtle)]">
        <span className="touch:hidden">↑↓ Choose</span>
        <span className="touch:hidden">↵ Read it</span>
        <span className="touch:hidden">{keysHere("⌘↵")} Work on this</span>
        <button type="button" data-jira-change="true" onClick={onChange} className={`${QUIET} ml-auto`}>{project} · Change project</button>
      </div>
    </>
  );
}

function IssueView({ issueKey, starting, failed, onRead, onWorkOn }: {
  issueKey: string;
  starting: boolean;
  failed: string;
  onRead: (key: string) => void;
  onWorkOn: () => void;
}) {
  const [issue, setIssue] = useState<JiraIssue | null>(null);
  const [problem, setProblem] = useState<HostProblem | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const load = () => {
    setProblem(null);
    jira.issue(issueKey).then(setIssue, (e) => setProblem(problemOf(e)));
  };
  useEffect(load, [issueKey]);
  const act = async (action: JiraAction) => {
    setBusy(true);
    setError("");
    try {
      setIssue(await jira.act(issueKey, action));
      return true;
    } catch (e) {
      setError(problemOf(e).text);
      return false;
    } finally {
      setBusy(false);
    }
  };
  if (problem) return <ProblemNote problem={problem} onRetry={load} />;
  if (!issue) return <Waiting>Asking Jira…</Waiting>;
  return (
    <>
      <div data-jira-issue={issue.key} className="min-h-[200px] flex-1 space-y-4 overflow-y-auto px-4 py-3">
        <div className="space-y-2.5">
          <h3 dir="auto" className="text-[15px] leading-snug font-semibold [overflow-wrap:anywhere]">{issue.title}</h3>
          <div className="flex flex-wrap items-center gap-2 text-[12px] text-[var(--fg-muted)]">
            <select
              aria-label="Status"
              data-jira-status={issue.status}
              value=""
              disabled={busy || issue.moves.length === 0}
              onChange={(e) => void act({ kind: "move", to: e.target.value })}
              className={`${FIELD} !w-auto font-medium`}
            >
              <option value="">{issue.status}</option>
              {issue.moves.map(({ id, to }) => <option key={id} value={id}>Move to {to}</option>)}
            </select>
            <span>{[issue.kind, issue.priority, issue.assignee || "Assigned to nobody"].filter(Boolean).join(" · ")}</span>
            <button type="button" disabled={busy} onClick={() => void act({ kind: "assign", to_me: !issue.mine })} className={QUIET}>
              {issue.mine ? "Give it back" : "Assign to me"}
            </button>
          </div>
          <p className="text-[12px] text-[var(--fg-subtle)]">
            {[`${issue.reporter || "Someone"}, ${ago(issue.created_at)}`, ...issue.labels].join(" · ")}
          </p>
        </div>
        {error && <Failure>{error}</Failure>}
        {issue.description ? <Outside>{fromWiki(issue.description)}</Outside> : <p className="text-[var(--fg-muted)]">It has no description.</p>}
        {issue.related.length > 0 && (
          <section>
            <SectionTitle>Related</SectionTitle>
            {issue.related.map((one) => (
              <button key={`${one.how}${one.key}`} type="button" onClick={() => onRead(one.key)} className="nb-menu-row">
                <span className="shrink-0 text-[11.5px] text-[var(--fg-subtle)]">{one.how} {one.key}</span>
                <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{one.title}</span>
              </button>
            ))}
          </section>
        )}
        {issue.older_comments > 0 && <p className="text-[var(--fg-muted)]">{count(issue.older_comments, "older comment")} in Jira.</p>}
        {issue.comments.map((comment) => (
          <article key={comment.id} className="border-t border-[var(--border)] pt-3">
            <p className="mb-1 text-[12px] text-[var(--fg-muted)]">
              <span className="font-semibold text-[var(--fg)]">{comment.author}</span> {ago(comment.created_at)}
            </p>
            <Outside>{fromWiki(comment.body)}</Outside>
          </article>
        ))}
        <WriteBox label="Comment" placeholder="Write a comment" button="Comment" busy={busy} onSend={(body) => act({ kind: "comment", body })} />
      </div>
      {failed && <div className="px-3 pb-2"><Failure>{failed}</Failure></div>}
      <footer className="flex items-center gap-2 border-t border-[var(--border)] px-4 py-3">
        <a href={issue.url} target="_blank" rel="noopener noreferrer" className={`${QUIET} mr-auto`}>
          <ExternalLink className="h-3.5 w-3.5" />
          Open in Jira
        </a>
        <button type="button" data-jira-work-on={issue.key} disabled={starting} onClick={onWorkOn} className={PRIMARY}>
          {starting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          Work on this
        </button>
      </footer>
    </>
  );
}
