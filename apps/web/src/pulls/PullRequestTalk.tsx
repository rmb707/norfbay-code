import { useEffect, useState } from "react";
import { Bot, Check, CheckCircle2, ChevronRight, CircleDashed, ExternalLink, Loader2, MessageSquare, Plus, X } from "lucide-react";
import { errorText } from "../api";
import { RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import { Failure, FIELD, Outside, QUIET, SectionTitle, WriteBox } from "./parts";
import { ago, count, pullRequests, type CommentThread, type PullRequest, type PullRequestComment, siteOf } from "./pulls";
import type { Pull } from "./usePull";

/** Who reviews it, and everything that was said, oldest first. */
export function PullRequestTalk({ it, pull }: { it: Pull; pull: PullRequest }) {
  const said: { at: string; key: string; node: React.ReactNode }[] = [
    ...pull.reviews.map((review) => ({ at: review.created_at, key: review.id, node: <Said comment={review} /> })),
    ...pull.comments.map((comment) => ({ at: comment.created_at, key: comment.id, node: <Said comment={comment} /> })),
    ...pull.threads.map((thread) => ({ at: thread.comments[0].created_at, key: thread.id, node: <ThreadCard it={it} thread={thread} /> })),
  ].sort((a, b) => a.at.localeCompare(b.at));
  return (
    <section aria-label="Conversation" data-pull-talk="true" className="space-y-3">
      <Reviewers it={it} pull={pull} />
      <div>
        <SectionTitle>Conversation</SectionTitle>
        {pull.older_comments > 0 && (
          <a href={pull.url} target="_blank" rel="noopener noreferrer" className={`${QUIET} mb-1.5 !px-0`}>
            {count(pull.older_comments, "older comment")} on {siteOf(pull.url)}
            <ExternalLink className="h-3 w-3" />
          </a>
        )}
        <ol className="space-y-2">
          {said.map(({ key, node }) => (
            <li key={key}>{node}</li>
          ))}
        </ol>
        <div className={said.length ? "mt-2.5" : ""}>
          <WriteBox
            label="Write a comment"
            placeholder="Write a comment"
            button="Comment"
            busy={it.busy === "comment"}
            onSend={(body) => it.act("comment", { kind: "comment", body })}
          />
          {it.failed?.action === "comment" && (
            <div className="mt-1.5">
              <Failure>{it.failed.problem.text}</Failure>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

const VERDICTS = {
  approved: { words: "approved it", tone: "text-[var(--success)]" },
  changes_requested: { words: "asked for changes", tone: "text-[var(--warning)]" },
  commented: { words: "reviewed it", tone: "text-[var(--fg-muted)]" },
  dismissed: { words: "had a review that no longer counts", tone: "text-[var(--fg-subtle)]" },
};

function Said({ comment }: { comment: PullRequestComment }) {
  const verdict = comment.verdict && VERDICTS[comment.verdict];
  const text = comment.body.trim();
  return (
    <article data-pull-comment={comment.id} className={text ? "rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 py-2.5" : "px-1 py-0.5"}>
      <ByLine comment={comment} verdict={verdict} />
      {text && (
        <div className="mt-1.5">
          <Outside>{text}</Outside>
        </div>
      )}
    </article>
  );
}

function ByLine({ comment, verdict }: { comment: PullRequestComment; verdict?: { words: string; tone: string } }) {
  return (
    <p className="flex min-w-0 flex-wrap items-center gap-x-1.5 text-[12px] text-[var(--fg-muted)]">
      <span className="font-semibold text-[var(--fg)]">{comment.author}</span>
      {comment.bot && (
        <Tooltip label="A program wrote this">
          <Bot tabIndex={0} aria-label="A program" className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]" />
        </Tooltip>
      )}
      {verdict && <span className={`font-medium ${verdict.tone}`}>{verdict.words}</span>}
      <a href={comment.url || undefined} target="_blank" rel="noopener noreferrer" title={new Date(comment.created_at).toLocaleString()} className="tabular-nums text-[11.5px] text-[var(--fg-subtle)] hover:underline">
        {ago(comment.created_at)}
      </a>
    </p>
  );
}

/** Comments about one place in the code, with a reply and a way to be done with it. */
export function ThreadCard({ it, thread, inCode = false }: { it: Pull; thread: CommentThread; inCode?: boolean }) {
  const [open, setOpen] = useState(!thread.resolved);
  const [replying, setReplying] = useState(false);
  useEffect(() => setOpen(!thread.resolved), [thread.resolved]);
  const { from, line } = thread;
  const place = `${thread.path}${line ? `:${from ? `${from}-` : ""}${line}` : ""}`;
  const height = from && line ? line - from + 1 : 1;
  const name = `thread:${thread.id}`;
  const [first] = thread.comments;
  return (
    <article data-pull-thread={thread.id} data-resolved={thread.resolved} className={`overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] text-[12.5px] ${inCode ? "font-sans" : ""}`}>
      {(!inCode || thread.resolved) && (
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="flex min-h-8 w-full items-center gap-2 px-3 py-1.5 text-left hover:bg-[var(--surface-hover)] touch:min-h-11"
        >
          {thread.resolved ? (
            <CheckCircle2 aria-label="Resolved:" className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          ) : (
            <MessageSquare aria-hidden="true" className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
          )}
          {inCode ? (
            <span className="shrink-0">Resolved</span>
          ) : (
            <span className="min-w-0 truncate font-mono text-[11.5px]" title={place}>
              {place}
            </span>
          )}
          {thread.outdated && !thread.resolved && <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">The code has changed since</span>}
          {!open && (
            <span className="min-w-0 flex-1 truncate text-[12px] text-[var(--fg-subtle)]">
              {first.author}: {first.body}
            </span>
          )}
          <ChevronRight aria-hidden="true" className={`ml-auto h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
        </button>
      )}
      {open && (
        <div className={inCode && !thread.resolved ? "" : "border-t border-[var(--border)]"}>
          {inCode && height > 1 && <p className="px-3 pt-2 tabular-nums text-[11.5px] text-[var(--fg-muted)]">About lines {from}–{line}</p>}
          {!inCode && thread.code && <CodeAround code={thread.code} height={height} />}
          <div className="space-y-3 px-3 py-2.5">
            {thread.comments.map((comment) => (
              <div key={comment.id} data-pull-comment={comment.id}>
                <ByLine comment={comment} />
                <div className="mt-1">
                  <Outside>{comment.body}</Outside>
                </div>
              </div>
            ))}
            {replying && (
              <WriteBox
                autoFocus
                label={`Reply to ${first.author}`}
                placeholder="Write a reply"
                button="Reply"
                busy={it.busy === name}
                onCancel={() => setReplying(false)}
                onSend={async (body) => {
                  const sent = await it.act(name, { kind: "reply", thread: thread.id, body });
                  if (sent) setReplying(false);
                  return sent;
                }}
              />
            )}
            {it.failed?.action === name && <Failure>{it.failed.problem.text}</Failure>}
            {!replying && (thread.can_reply || thread.can_resolve) && (
              <div className="-mx-2 -mb-1 flex items-center gap-0.5">
                {thread.can_reply && (
                  <button type="button" onClick={() => setReplying(true)} className={QUIET}>
                    Reply
                  </button>
                )}
                {thread.can_resolve && (
                  <button
                    type="button"
                    data-pull-resolve={thread.resolved ? "again" : "true"}
                    disabled={it.busy !== ""}
                    onClick={() => void it.act(name, { kind: "resolve", thread: thread.id, resolved: !thread.resolved })}
                    className={QUIET}
                  >
                    {it.busy === name ? <Loader2 className="h-3 w-3 animate-spin" /> : !thread.resolved && <Check className="h-3 w-3" />}
                    {thread.resolved ? "Open it again" : "Resolve"}
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </article>
  );
}

/** The last lines of the piece of diff a comment was written under. `height` is how many of them it is about. */
function CodeAround({ code, height }: { code: string; height: number }) {
  const lines = code.split("\n").filter((line) => !line.startsWith("@@")).slice(-Math.max(4, height));
  return (
    <pre className="max-h-48 overflow-auto border-b border-[var(--border)] bg-[var(--code-bg)] py-1.5 font-mono text-[11px] leading-[1.6]">
      {lines.map((line, i) => (
        <div
          key={i}
          className={`px-3 ${
            line.startsWith("+")
              ? "bg-[color-mix(in_srgb,var(--success)_11%,transparent)]"
              : line.startsWith("-")
                ? "bg-[color-mix(in_srgb,var(--danger)_11%,transparent)]"
                : ""
          }`}
        >
          {line || " "}
        </div>
      ))}
    </pre>
  );
}

function Reviewers({ it, pull }: { it: Pull; pull: PullRequest }) {
  const [asking, setAsking] = useState<MenuAnchor | null>(null);
  const verdicts = new Map<string, string>();
  for (const { author, verdict } of pull.reviews) {
    if (author !== pull.author && verdict && (verdict !== "commented" || !verdicts.has(author))) verdicts.set(author, verdict);
  }
  const waiting = pull.reviewers.map((name) => [name, "asked"] as const);
  const people = [...waiting, ...[...verdicts].filter(([name]) => !pull.reviewers.includes(name))];
  const canAsk = pull.stage === "open" && pull.can_write;
  if (people.length === 0 && !canAsk) return null;
  return (
    <div data-pull-reviewers="true">
      <SectionTitle>Reviewers</SectionTitle>
      <div className="flex flex-wrap items-center gap-1.5">
        {people.map(([name, verdict]) => {
          const [words, tone] =
            verdict === "approved" ? ["approved", "text-[var(--success)]"]
            : verdict === "changes_requested" ? ["asked for changes", "text-[var(--warning)]"]
            : verdict === "asked" ? ["hasn't answered yet", "text-[var(--fg-subtle)]"]
            : ["commented", "text-[var(--fg-muted)]"];
          return (
            <span key={name} className="inline-flex h-7 max-w-full items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)] pl-2.5 pr-2.5 text-[12px]">
              {verdict === "approved" ? <Check aria-hidden="true" className={`h-3 w-3 shrink-0 ${tone}`} /> : verdict === "asked" && <CircleDashed aria-hidden="true" className={`h-3 w-3 shrink-0 ${tone}`} />}
              <span className="truncate font-medium">{name}</span>
              <span className={`shrink-0 text-[11.5px] ${tone}`}>{words}</span>
              {verdict === "asked" && canAsk && (
                <button
                  type="button"
                  aria-label={`Don't ask ${name}`}
                  title={`Don't ask ${name}`}
                  disabled={it.busy !== ""}
                  onClick={() => void it.act("reviewers", { kind: "reviewers", login: name, wanted: false })}
                  className="-mr-1 flex h-5 w-5 items-center justify-center rounded-full text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-7 touch:w-7"
                >
                  <X className="h-3 w-3" />
                </button>
              )}
            </span>
          );
        })}
        {canAsk && (
          <button type="button" data-pull-ask-review="true" aria-haspopup="dialog" aria-expanded={asking !== null} onClick={(e) => setAsking(asking ? null : { button: e.currentTarget, align: "left" })} className={QUIET}>
            {it.busy === "reviewers" ? <Loader2 className="h-3 w-3 animate-spin" /> : <Plus className="h-3 w-3" />}
            Ask for a review
          </button>
        )}
      </div>
      {it.failed?.action === "reviewers" && (
        <div className="mt-1.5">
          <Failure>{it.failed.problem.text}</Failure>
        </div>
      )}
      {asking && (
        <RowMenu anchor={asking} role="dialog" label="Ask for a review" className="w-60" onClose={() => setAsking(null)}>
          <PeopleSearch
            url={pull.url}
            without={people.filter(([, verdict]) => verdict === "asked").map(([name]) => name)}
            onPick={(login) => {
              setAsking(null);
              void it.act("reviewers", { kind: "reviewers", login, wanted: true });
            }}
          />
        </RowMenu>
      )}
    </div>
  );
}

function PeopleSearch({ url, without, onPick }: { url: string; without: string[]; onPick: (login: string) => void }) {
  const [words, setWords] = useState("");
  const [people, setPeople] = useState<string[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    const timer = window.setTimeout(() => {
      pullRequests.people(url, words).then(
        (answer) => {
          if (!current) return;
          setError("");
          setPeople(answer.people);
        },
        (err) => current && setError(errorText(err)),
      );
    }, words ? 200 : 0);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [url, words]);
  const shown = people?.filter((name) => !without.includes(name)).slice(0, 8);
  return (
    <div className="p-1">
      <input
        autoFocus
        aria-label="Find someone"
        value={words}
        onChange={(e) => setWords(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter" || !shown?.[0]) return;
          e.preventDefault();
          onPick(shown[0]);
        }}
        placeholder="Find someone"
        spellCheck={false}
        autoCapitalize="off"
        className={FIELD}
      />
      <div className="mt-1">
        {error && <p role="alert" className="px-2 py-1.5 text-[var(--danger)]">{error}</p>}
        {!people && !error && <p role="status" className="px-2 py-1.5 text-[var(--fg-muted)]">Looking for people…</p>}
        {shown?.map((name) => (
          <button
            key={name}
            type="button"
            onClick={() => onPick(name)}
            className="block w-full truncate rounded-lg px-2 py-1.5 text-left font-medium hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] focus-visible:outline-none touch:min-h-11"
          >
            {name}
          </button>
        ))}
        {shown?.length === 0 && !error && <p className="px-2 py-1.5 text-[var(--fg-muted)]">{words ? "Nobody here has that name." : "There is nobody else to ask."}</p>}
      </div>
    </div>
  );
}
