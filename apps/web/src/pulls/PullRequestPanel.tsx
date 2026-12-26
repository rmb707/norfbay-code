import { useEffect, useRef, useState } from "react";
import { ChevronDown, CircleX, ExternalLink, GitPullRequest, GitPullRequestDraft, Link2, MessageSquare, MoreHorizontal, RefreshCw, Unlink } from "lucide-react";
import { copyText } from "../components/CopyButton";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import { integrations } from "../integrations";
import { moveBetweenTabs } from "../tabKeys";
import type { Thread } from "../types";
import { Failure, Outside, ProblemNote, SECONDARY } from "./parts";
import { PullRequestChecks } from "./PullRequestChecks";
import { PullRequestFiles, useReviewDraft } from "./PullRequestFiles";
import { PullRequestState } from "./PullRequestState";
import { PullRequestTalk } from "./PullRequestTalk";
import { ago, count, pullRequests, STATUS_WORDS, type PullRequest, siteOf } from "./pulls";
import { usePull } from "./usePull";
import type { ThreadPull } from "./useThreadPulls";

/** The side panel view of a pull request: its state, checks, conversation and changes. */
export function PullRequestPanel({
  url,
  pulls,
  projectId,
  threadId,
  working,
  onShow,
  onFind,
  onOpenThread,
  onSendToChat,
}: {
  /** The one that was picked. The thread's own newest one when nothing was. */
  url: string | null;
  pulls: ThreadPull[];
  projectId: string;
  threadId: string | null;
  /** The agent of the thread is at work. */
  working: boolean;
  onShow: (url: string) => void;
  onFind: () => void;
  onOpenThread: (thread: Thread) => void;
  onSendToChat: (text: string) => void;
}) {
  const shown = url ?? pulls[0]?.url;
  if (!shown) {
    return (
      <div data-pull-panel="empty" className="px-6 py-10 text-center text-[12.5px] text-[var(--fg-muted)]">
        <GitPullRequest className="mx-auto mb-2.5 h-5 w-5 text-[var(--fg-subtle)]" aria-hidden="true" />
        <h2 className="mb-1 text-[13px] font-medium text-[var(--fg)]">This thread has no pull request yet</h2>
        <p>One that you or the agent opens for its work shows up here.</p>
        <button type="button" onClick={onFind} className={`mt-3.5 ${SECONDARY}`}>
          Look through the open ones
        </button>
      </div>
    );
  }
  return (
    <OnePullRequest
      key={shown}
      url={shown}
      mine={pulls.find((pull) => pull.url === shown) ?? null}
      others={pulls.filter((pull) => pull.url !== shown)}
      {...{ projectId, threadId, working, onShow, onOpenThread, onSendToChat }}
    />
  );
}

function OnePullRequest({
  url,
  mine,
  others,
  projectId,
  threadId,
  working,
  onShow,
  onOpenThread,
  onSendToChat,
}: {
  url: string;
  mine: ThreadPull | null;
  others: ThreadPull[];
  projectId: string;
  threadId: string | null;
  working: boolean;
  onShow: (url: string) => void;
  onOpenThread: (thread: Thread) => void;
  onSendToChat: (text: string) => void;
}) {
  const it = usePull(url);
  const { pull, problem, loading, refresh } = it;
  const [tab, setTab] = useState<"overview" | "changes">("overview");
  const review = useReviewDraft(url);

  if (!pull) {
    return problem ? (
      <ProblemNote problem={problem} busy={loading} onRetry={() => void refresh(true)} />
    ) : (
      <div data-pull-panel="loading" data-nb-loading="true" role="status" aria-label="Reading the pull request" className="space-y-3 p-1">
        {["w-3/4 h-5", "w-1/2 h-4", "w-full h-24", "w-full h-16"].map((size) => (
          <div key={size} className={`${size} rounded-lg bg-[var(--surface)] motion-safe:animate-pulse`} />
        ))}
      </div>
    );
  }

  return (
    <div data-pull-panel={pull.number} className="space-y-3 text-[12.5px] text-[var(--fg)]">
      <Header {...{ pull, mine, others, loading, refresh, threadId, onShow }} act={it.act} run={it.run} />
      {it.failed?.action === "linear" && <Failure>{it.failed.problem.text}</Failure>}
      {problem && (
        <p role="status" className="rounded-lg bg-[color-mix(in_srgb,var(--warning)_10%,transparent)] px-2.5 py-2 text-[12px]">
          {problem.text} This is how it was before.
        </p>
      )}
      <div role="tablist" aria-label="Pull request" onKeyDown={moveBetweenTabs} className="nb-segmented-glass inline-flex gap-0.5 rounded-[10px] p-0.5 text-[12px]">
        {(["overview", "changes"] as const).map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            id={`nb-pull-tab-${id}`}
            aria-selected={tab === id}
            aria-controls="nb-pull-view"
            tabIndex={tab === id ? 0 : -1}
            onClick={() => setTab(id)}
            className={`inline-flex items-center gap-1.5 rounded-[8px] px-2.5 py-1 font-medium transition-colors ${
              tab === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            {id === "overview" ? "Overview" : "Changes"}
            {id === "changes" && <span className="tabular-nums text-[11px] text-[var(--fg-subtle)]">{pull.changed_files.toLocaleString()}</span>}
          </button>
        ))}
      </div>
      <div role="tabpanel" id="nb-pull-view" aria-labelledby={`nb-pull-tab-${tab}`}>
        {tab === "overview" ? (
          <div className="space-y-5">
            <PullRequestState
              it={it}
              pull={pull}
              watch={mine?.watch ?? null}
              linked={Boolean(mine)}
              onSeeChanges={() => {
                it.markSeen(pull.head);
                setTab("changes");
              }}
              {...{ projectId, threadId, working, onOpenThread }}
            />
            {pull.body.trim() && <Description text={pull.body} />}
            {pull.checks.length > 0 && <PullRequestChecks it={it} pull={pull} />}
            <PullRequestTalk it={it} pull={pull} />
          </div>
        ) : (
          <PullRequestFiles it={it} pull={pull} projectId={projectId} threadId={threadId} review={review} onSendToChat={onSendToChat} />
        )}
      </div>
    </div>
  );
}

function Header({
  pull,
  mine,
  others,
  loading,
  refresh,
  threadId,
  act,
  run,
  onShow,
}: {
  pull: PullRequest;
  mine: ThreadPull | null;
  others: ThreadPull[];
  loading: boolean;
  refresh: (fresh?: boolean) => Promise<void>;
  threadId: string | null;
  act: ReturnType<typeof usePull>["act"];
  run: ReturnType<typeof usePull>["run"];
  onShow: (url: string) => void;
}) {
  const [menu, setMenu] = useState<{ anchor: MenuAnchor; which: "more" | "others" } | null>(null);
  const open = (which: "more" | "others") => (e: React.MouseEvent<HTMLElement>) =>
    setMenu(menu ? null : { anchor: { button: e.currentTarget, ...(which === "others" && { align: "left" as const }) }, which });
  const status = STATUS_WORDS[pull.status];
  // Set when the thread began with an issue in Linear.
  const [ticket, setTicket] = useState<{ id: string; identifier: string } | null>(null);
  const [told, setTold] = useState(false);
  useEffect(() => {
    let current = true;
    setTicket(null);
    if (threadId) integrations.linear.ofThread(threadId).then(({ issue }) => current && setTicket(issue), () => {});
    return () => void (current = false);
  }, [threadId]);
  return (
    <header>
      <div className="flex items-start gap-1 [&_.nb-tool-btn]:-my-1 touch:[&_.nb-tool-btn]:-my-3">
        <h2 dir="auto" className="min-w-0 flex-1 text-[15px] font-semibold leading-snug tracking-[-0.01em] [overflow-wrap:anywhere]">
          {pull.title}{" "}
          <span className="whitespace-nowrap font-normal tabular-nums text-[var(--fg-subtle)]">#{pull.number}</span>
        </h2>
        {others.length > 0 && (
          <Tooltip label="Other pull requests of this thread" side="bottom">
            <button type="button" aria-haspopup="menu" aria-expanded={menu?.which === "others"} onClick={open("others")} className="nb-tool-btn">
              <span className="tabular-nums">{others.length + 1}</span>
              <ChevronDown className="h-3 w-3" />
            </button>
          </Tooltip>
        )}
        <Tooltip label="Refresh" side="bottom">
          <button type="button" disabled={loading} onClick={() => void refresh(true)} className="nb-tool-btn">
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "motion-safe:animate-spin" : ""}`} />
          </button>
        </Tooltip>
        <Tooltip label="More" side="bottom">
          <button type="button" data-pull-more="true" aria-haspopup="menu" aria-expanded={menu?.which === "more"} onClick={open("more")} className="nb-tool-btn">
            <MoreHorizontal className="h-4 w-4" />
          </button>
        </Tooltip>
      </div>
      <p className="mt-1 leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
        <span data-pull-status={pull.status} className="mr-1.5 inline-flex items-center gap-1.5 font-medium" style={{ color: status.tone }}>
          <span aria-hidden="true" className="h-1.5 w-1.5 rounded-full bg-current" />
          {status.label}
        </span>
        by {pull.author} {ago(pull.created_at)} · {count(pull.commits, "commit")} from{" "}
        <code className="font-mono text-[11.5px] text-[var(--fg)]">{pull.from_fork ? `${pull.branch_repo ?? "a deleted copy"}:${pull.branch}` : pull.branch}</code> into{" "}
        <code className="font-mono text-[11.5px] text-[var(--fg)]">{pull.base}</code>
      </p>

      {menu?.which === "others" && (
        <RowMenu anchor={menu.anchor} label="Pull requests of this thread" className="w-72" onClose={() => setMenu(null)}>
          {others.map((other) => (
            <MenuItem key={other.url} hint={STATUS_WORDS[other.status].label} onSelect={() => onShow(other.url)}>
              <span className="truncate">
                #{other.number} {other.title}
              </span>
            </MenuItem>
          ))}
        </RowMenu>
      )}
      {menu?.which === "more" && (
        <RowMenu anchor={menu.anchor} label="Pull request" className="w-60" onClose={() => setMenu(null)}>
          <MenuItem icon={ExternalLink} onSelect={() => window.open(pull.url, "_blank", "noopener,noreferrer")}>
            Open on {siteOf(pull.url)}
          </MenuItem>
          <MenuItem icon={Link2} onSelect={() => void copyText(pull.url)}>
            Copy link
          </MenuItem>
          {ticket && (
            <MenuItem
              icon={MessageSquare}
              disabled={told}
              onSelect={() => void run("linear", async () => void (await integrations.linear.sync({ issue_id: ticket.id, pr_url: pull.url }))).then(setTold)}
            >
              {told ? `Its link is in ${ticket.identifier}` : `Post its link in ${ticket.identifier}`}
            </MenuItem>
          )}
          {pull.stage === "open" && pull.can_edit && (
            <>
              <MenuDivider />
              {!pull.draft && (
                <MenuItem icon={GitPullRequestDraft} onSelect={() => void act("draft", { kind: "draft", draft: true })}>
                  Make it a draft again
                </MenuItem>
              )}
              <MenuItem icon={CircleX} onSelect={() => void act("close", { kind: "close", closed: true })}>
                Close without merging
              </MenuItem>
            </>
          )}
          {mine?.linked && threadId && (
            <>
              <MenuDivider />
              <MenuItem icon={Unlink} hint={`It stays open on ${siteOf(pull.url)}`} onSelect={() => void pullRequests.unlink(threadId, pull.url)}>
                Remove from this thread
              </MenuItem>
            </>
          )}
        </RowMenu>
      )}
    </header>
  );
}

const FOLDED = 168;

function Description({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  const [tall, setTall] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const watch = new ResizeObserver(() => setTall(el.scrollHeight > FOLDED + 40));
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  const folded = tall && !open;
  return (
    <section aria-label="Description">
      <div
        inert={folded || undefined}
        style={folded ? { maxHeight: FOLDED, maskImage: "linear-gradient(to bottom, black 60%, transparent)" } : undefined}
        className="overflow-hidden"
      >
        <div ref={ref}>
          <Outside>{text}</Outside>
        </div>
      </div>
      {tall && (
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="mt-1 text-[12px] font-medium text-[var(--accent)] hover:underline touch:min-h-11">
          {open ? "Show less" : "Show all of it"}
        </button>
      )}
    </section>
  );
}

