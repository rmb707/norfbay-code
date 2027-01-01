import { memo, useMemo, useRef, useState } from "react";
import { Bot, Brain, CheckCircle2, ChevronRight, CornerDownLeft, GitFork, PencilLine, RotateCcw, Shuffle } from "lucide-react";
import { usePhone } from "../hooks/usePhone";
import { PhoneActions } from "./PhoneActions";
import { SentMessage } from "./SentMessage";
import { STEER_MARKER_RE, STOP_MARKER_RE, firstLine, writtenByPerson } from "../threadTimeline";
import { GoalDivider } from "./Goal";
import { ApprovalReason, approvedCall } from "./ApprovalReason";
import { isFromAgent } from "../composer/message";
import { quote, selectedInReply } from "../composer/quotes";
import { MarkdownView } from "./MarkdownView";
import { CopyButton } from "./CopyButton";
import { TurnFailureNotice, type Waiting } from "./TurnFailureNotice";
import { UnsavedNotice } from "./UnsavedNotice";
import { readTurnMeta, splitTurnFailure, type TurnFix } from "../turnFailure";
import { useNearScreen } from "../hooks/useTimelineScroll";
import { SummaryDivider } from "./SummaryDivider";
import type { AgentName } from "../crew/crew";
import { DraftNote } from "../crew/DraftNote";
import { CrewReply } from "../crew/CrewReply";
import { RunNote } from "../actions/RunNote";
import { AutomationNote } from "../automations/AutomationNote";
import { PullRequestNote } from "../pulls/PullRequestNote";
import { Tooltip } from "./Tooltip";
import { VoiceReadbackButton } from "./VoiceReadbackButton";
import { TurnActivity } from "./WorkLog";
import { isWentOn, replyParts, told } from "../workLog";
import type { Goal, SubagentLane, TimelineItem } from "../types";
import { ModelIcon } from "./ModelIcon";
import { isQuietReply } from "../led";
import { formatDuration, formatModelLabel, formatProviderName, useModelNames } from "../modelLabels";
import { formatTimeFull, formatTimeShort } from "../utils/notifications";

const ROW_ACTION =
  "inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] whitespace-nowrap text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:px-2.5";

/** The buttons of a message. With a finger there is no hovering, so older messages show theirs after a tap. */
const rowActions = (shown: boolean) =>
  `flex items-center gap-1 opacity-0 transition-opacity focus-within:opacity-100 touch:opacity-100 ${shown ? "" : "touch:not-focus-within:sr-only"}`;

const TAPPED_ELSEWHERE = "a, button, summary, input, textarea, video, audio, iframe, [role=button]";

interface TimelineRowProps {
  item: TimelineItem;
  /** Far from the visible part when the list was drawn: wait until it comes near. */
  lazy?: boolean;
  /** The last message: only a turn that failed just now asks to be solved. */
  latest?: boolean;
  /** Belongs to the last exchange. */
  recent?: boolean;
  /** Sent while the agent works, and not read by it yet. */
  unread?: boolean;
  /** Takes it back before the agent reads it. */
  onTakeBack?: (item: TimelineItem, edit: boolean) => void;
  /** Find in thread chose a match in here, so nothing may stay folded. */
  isActiveFindMatch?: boolean;
  /** The words it looks for. */
  find?: RegExp;
  /** What the model thought before this reply. */
  thoughts?: string;
  /** Of the last answer of an agent the person made: the task it had. */
  lane?: SubagentLane;
  onAnswerAgent?: (agent: AgentName) => void;
  /** The rest of this reply stands below. */
  goesOn?: boolean;
  /** Only what the reply says, without the work behind it. */
  quiet?: boolean;
  onInspectLane?: (laneId: string) => void;
  onReusePrompt?: (text: string) => void;
  onForkHere?: (itemId: string) => void;
  /** Go back to this message and write it anew. */
  onEditHere?: (item: TimelineItem) => void;
  onRegenerate?: (itemId: string) => void;
  /** The same, from another model. */
  onOtherModel?: (itemId: string) => void;
  onFixTurn?: (fix: TurnFix) => void;
  /** Its turn was refused, and NB Code tries again by itself. */
  waiting?: Waiting;
  onNotify?: (message: string) => void;
}

export const TimelineRow = memo(function TimelineRow({ lazy = false, ...row }: TimelineRowProps) {
  const [near, ref] = useNearScreen(!lazy);
  if (near) return <MessageRow {...row} />;
  // A guess at the final height keeps the scroll bar honest.
  return <div ref={ref} style={{ height: 60 + Math.min(4000, row.item.content.length / 4) }} />;
});

function MessageRow({
  item,
  latest,
  recent,
  unread,
  onTakeBack,
  isActiveFindMatch,
  find,
  thoughts,
  lane,
  onAnswerAgent,
  goesOn,
  quiet,
  onInspectLane,
  onReusePrompt,
  onForkHere,
  onEditHere,
  onRegenerate,
  onOtherModel,
  onFixTurn,
  waiting,
  onNotify,
}: Omit<TimelineRowProps, "lazy">) {
  useModelNames();
  const [openedByReader, setOpen] = useState(false);
  const open = openedByReader || !!isActiveFindMatch;
  const phone = usePhone();
  // iOS may clear a text selection when the action sheet takes focus.
  const passage = useRef<string | null>(null);
  const [tapped, setTapped] = useState(false);
  const onTap = (e: React.MouseEvent) => {
    if (phone || !window.matchMedia("(hover: none)").matches || window.getSelection()?.toString()) return;
    if (!(e.target as Element).closest(TAPPED_ELSEWHERE)) setTapped((on) => !on);
  };
  const meta = useMemo(() => readTurnMeta(item.metadata_json), [item.metadata_json]);
  const { failure, ...parts } = useMemo(() => {
    const { text, failure } = splitTurnFailure(item.role === "assistant" ? item.content : "", meta);
    return { failure: goesOn ? null : failure, ...replyParts(text.replace(STEER_MARKER_RE, "").replace(STOP_MARKER_RE, "").trimEnd(), meta) };
  }, [item.role, item.content, meta, goesOn]);
  const shortTime = formatTimeShort(item.created_at);
  const fullTime = formatTimeFull(item.created_at);

  if (meta.kind?.startsWith("goal_")) {
    return <GoalDivider text={item.content} status={meta.status as Goal["status"] | undefined} turnCount={meta.turns} seconds={meta.seconds} />;
  }

  if (item.role === "epoch_divider") {
    if (meta.kind === "action_run") return <RunNote note={meta} text={item.content} />;
    if (meta.kind === "crew_draft") return <DraftNote id={meta.draft} text={item.content} />;
    return (
      <div className="flex items-center gap-3 py-2">
        <div className="h-px flex-1 bg-[var(--border)]" />
        <span className="tabular-nums text-[11px] text-[var(--fg-subtle)]">{item.content}</span>
        <div className="h-px flex-1 bg-[var(--border)]" />
      </div>
    );
  }

  if (item.role === "summary") {
    return <SummaryDivider text={item.content} revealed={isActiveFindMatch} />;
  }

  if (item.role === "reasoning") {
    const firstSentence =
      item.content
        .slice(0, 2000)
        .split(/\n+/)
        .map((l) => l.replace(/^#+\s*/, "").replace(/\*\*|`/g, "").trim())
        .find((l) => l.length > 10) ?? "";
    return (
      <div className="text-[12px]">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
          className="-ms-1.5 flex max-w-full items-center gap-2 rounded-lg px-1.5 py-1 text-start text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
        >
          <ChevronRight className={`h-3 w-3 shrink-0 transition-transform duration-150 ease-out ${open ? "rotate-90" : ""}`} />
          <Brain aria-label="Reasoning:" className="h-3.5 w-3.5 shrink-0 opacity-70" />
          <span className="min-w-0 truncate">{firstSentence.slice(0, 200) || "Reasoning"}</span>
        </button>
        {open && (
          <div
            data-message-text="true"
            tabIndex={0}
            aria-label="Reasoning"
            className="nb-reveal mt-1 max-h-[60vh] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)]/60 px-3.5 py-2.5 [&>div]:text-[13px] [&>div]:text-[var(--fg-muted)]"
          >
            <MarkdownView content={item.content} whole={isActiveFindMatch} />
          </div>
        )}
      </div>
    );
  }

  if (item.role === "receipt" && meta.agent) {
    return (
      <CrewReply
        item={item}
        agent={meta.agent}
        meta={meta}
        lane={lane}
        thoughts={thoughts}
        find={find}
        onOpen={onInspectLane}
        onReply={onAnswerAgent}
        onNotify={onNotify}
      />
    );
  }

  // Whisper-quiet Subagent Activity Disclosure (never competes visually with conversation prose!)
  if (item.role === "receipt") {
    const laneId = meta.lane_id;
    const status = meta.status || "completed";
    const headline =
      item.content
        .split("\n")[0]
        ?.replace(/\*\*/g, "")
        .replace(/`/g, "")
        .replace(/^Lane Receipt\s*/, "")
        .replace(/^\[|\]/g, "")
        .replace(/\s*\(\s*completed\s*\)\s*$/i, "")
        .trim() || "The agent is done";

    return (
      <div className="text-xs">
        <div className="nb-receipt-pill flex items-center justify-between gap-2 rounded-[16px] px-3 py-2">
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen(!open)}
            className="flex min-w-0 flex-1 items-center gap-2 text-left text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11"
          >
            <ChevronRight className={`h-3 w-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ease-out ${open ? "rotate-90 text-[var(--accent)]" : ""}`} />
            {status === "completed" ? (
              <CheckCircle2 aria-label="Finished:" className="h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
            ) : (
              <Bot aria-label={`${status.replaceAll("_", " ")}:`} className="h-3.5 w-3.5 shrink-0 text-[var(--warning)]" />
            )}
            <span className="truncate text-[12.5px] font-medium tracking-[-0.01em] text-[var(--fg)]">{headline}</span>
          </button>

          {laneId && onInspectLane && (
            <Tooltip label="Open this agent" hint="Its full log and checks" tone="accent" side="left">
              <button
                type="button"
                onClick={() => onInspectLane(laneId)}
                className="shrink-0 rounded-full bg-[var(--glass-pill)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--accent-soft)] hover:text-[var(--accent)] active:scale-95 touch:min-h-11"
              >
                Open
              </button>
            </Tooltip>
          )}
        </div>
        {open && (
          <div data-message-text="true" className="nb-reveal mt-2 ml-3 border-l-2 border-[var(--success)]/45 pl-3.5">
            {/* The first line is the headline above. */}
            <MarkdownView content={item.content.split("\n").slice(1).join("\n") || item.content} whole={isActiveFindMatch} />
          </div>
        )}
      </div>
    );
  }

  if (item.role === "user") {
    if (isWentOn(item) || meta.kind === "background_task" || meta.kind === "memory_guard" || /^Resuming active work after update to v[\d.]+/i.test(item.content.trim())) {
      return (
        <div
          data-update-resume-divider="true"
          className="flex items-center gap-3 py-1.5 text-[11px] text-[var(--fg-subtle)]"
        >
          <div className="h-px flex-1 bg-[var(--border)]/70" />
          <span className="inline-flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/70 px-2.5 py-0.5 tabular-nums text-[10px]">
            <RotateCcw className="h-2.5 w-2.5 text-[var(--accent)]" />
            <span>{item.content.trim()}</span>
            {shortTime && <span className="opacity-65">· {shortTime}</span>}
          </span>
          <div className="h-px flex-1 bg-[var(--border)]/70" />
        </div>
      );
    }
    const answered = meta.kind === "answer" && typeof meta.question === "string" ? meta.question : null;
    const approved = approvedCall(item.content);
    // An answer belongs to the middle of a turn, and one that isn't saved yet has nothing to go back to.
    const canEdit = writtenByPerson(item) && meta.kind !== "answer" && !item.id.startsWith("opt_");
    return (
      <article data-sent-row aria-label={isFromAgent(item.content) ? "Message from an agent" : "You"} onClick={onTap} className="group/user flex flex-col items-end pt-1">
        <div
          style={{ boxShadow: "0 2px 10px -4px rgba(0,0,0,0.28), inset 0 1px 0 var(--glass-highlight)" }}
          className="max-w-[82%] rounded-[22px] bg-[var(--message-surface)] px-4 py-3 text-[14.5px] leading-[1.6] tracking-[-0.006em] text-[var(--fg)]"
        >
          {answered && (
            <p data-answered-question="true" dir="auto" title={answered} className="mb-1 line-clamp-2 text-[12px] leading-snug text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
              {answered}
            </p>
          )}
          {approved ? <ApprovalReason text={approved} /> : <SentMessage content={item.content} calls={meta.kind === "agent_call"} open={open} onToggle={() => setOpen(!open)} whole={isActiveFindMatch} />}
          {["pull_request", "jira_issue", "linear_issue"].includes(meta.kind ?? "") && item.thread_id && <PullRequestNote meta={meta} threadId={item.thread_id} />}
          {meta.kind === "automation" && <AutomationNote meta={meta} />}
        </div>
        <div className="mt-1 flex select-none flex-wrap-reverse items-center justify-end gap-x-1.5 pr-1.5 text-[11px] text-[var(--fg-subtle)]">
          <PhoneActions title="Message actions">
            <div data-row-buttons className={`${rowActions(phone || recent || tapped)} group-hover/user:opacity-100`}>
              {onReusePrompt && (
                <button
                  type="button"
                  data-user-reuse-btn="true"
                  onClick={() => onReusePrompt(item.content)}
                  className={ROW_ACTION}
                  title="Put this message in the message box"
                >
                  <CornerDownLeft className="h-3 w-3" />
                  <span>Reuse</span>
                </button>
              )}
              {onEditHere && canEdit && (
                <button
                  type="button"
                  data-row-edit-btn="true"
                  onClick={() => onEditHere(item)}
                  className={ROW_ACTION}
                  title="Go back to this message and write it anew"
                >
                  <PencilLine className="h-3 w-3" />
                  <span>
                    Edit<span className="max-sm:hidden"> from here</span>
                  </span>
                </button>
              )}
              {onForkHere && (
                <button
                  type="button"
                  data-row-fork-btn="true"
                  onClick={() => onForkHere(item.id)}
                  className={ROW_ACTION}
                  title="Start a new thread from here"
                >
                  <GitFork className="h-3 w-3" />
                  <span>Fork</span>
                </button>
              )}
              <CopyButton text={item.content} title="Copy message" className={ROW_ACTION} data-user-copy-btn="true" />
            </div>
            {shortTime && !unread && (
              <time dateTime={item.created_at} title={fullTime} className="whitespace-nowrap tabular-nums">
                {shortTime}
              </time>
            )}
          </PhoneActions>
          {unread && <span data-unread="true">The agent reads this at its next step</span>}
          {unread && onTakeBack && meta.hands_back && (
            <span className="flex shrink-0 items-center gap-0.5 text-[var(--fg-muted)]">
              <button type="button" data-unread-edit="true" onClick={() => onTakeBack(item, true)} className={ROW_ACTION}>
                Edit
              </button>
              <button type="button" data-unread-remove="true" onClick={() => onTakeBack(item, false)} className={`${ROW_ACTION} hover:text-[var(--danger)]`}>
                Remove
              </button>
            </span>
          )}
        </div>
      </article>
    );
  }

  const totalTok = item.tokens_in + item.tokens_out;
  const tokLabel =
    totalTok >= 1000 ? `${(totalTok / 1000).toFixed(1)}k tokens` : totalTok > 0 ? `${totalTok} tokens` : null;
  const reply = quiet ? told(parts) : parts.answer;
  const author = item.model ? formatModelLabel(item.model) : item.provider_id ? formatProviderName(item.provider_id) : "NB Code";

  if (isQuietReply(item.content)) return <p data-quiet-reply="true" className="text-[12px] text-[var(--fg-subtle)]">Nothing new for you.</p>;

  if (meta.kind === "told") {
    return (
      <article data-told="true" aria-label={`Message from ${author}`} onClick={onTap} className="group flex items-end gap-3">
        <div data-message-text="true" className="min-w-0 flex-1">
          <MarkdownView content={item.content} whole={isActiveFindMatch} />
        </div>
        <div className="flex shrink-0 select-none items-center gap-1.5 text-[11px] tabular-nums text-[var(--fg-subtle)]">
          <PhoneActions title="Message actions">
            <CopyButton text={item.content} title="Copy message" className={`${ROW_ACTION} ${rowActions(phone || tapped)} group-hover:opacity-100`} />
            {shortTime && <time dateTime={item.created_at} title={fullTime}>{shortTime}</time>}
          </PhoneActions>
        </div>
      </article>
    );
  }

  return (
    <article data-reply="true" aria-label={`Reply from ${author}`} onClick={onTap} className="group space-y-1.5">
      {!quiet && Boolean(parts.notes.length || meta.tools?.length || meta.plan?.length) && (
        <TurnActivity
          messageId={item.id}
          meta={meta}
          notes={parts.notes}
          thoughts={thoughts}
          durationMs={meta.duration_ms ?? item.latency_ms ?? null}
          endedAt={item.created_at}
          find={find}
        />
      )}
      {reply && (
        <div data-message-text="true">
          <MarkdownView content={reply} whole={isActiveFindMatch} />
        </div>
      )}
      {meta.stopped_by_user && <p className="text-[12px] text-[var(--fg-subtle)]">You stopped this reply.</p>}
      {meta.unsaved && <UnsavedNotice reason={meta.unsaved} text={told(parts)} />}
      {failure && (
        <TurnFailureNotice
          failure={failure}
          waiting={waiting}
          onRetry={latest && onRegenerate ? () => onRegenerate(item.id) : undefined}
          onOtherModel={latest && onOtherModel ? () => onOtherModel(item.id) : undefined}
          onFix={latest && onRegenerate ? onFixTurn : undefined}
        />
      )}
      {!meta.goes_on && !goesOn && (
        <PhoneActions title="Reply actions" onPrepare={() => {
          const selected = selectedInReply();
          passage.current = selected?.messageId === item.id ? selected.text : null;
        }}>
          <div data-message-actions className="flex select-none flex-wrap items-center gap-x-1.5 pt-0.5 text-[11px] whitespace-nowrap tabular-nums text-[var(--fg-subtle)]">
            <span className="inline-flex items-center gap-1.5 font-medium text-[var(--fg-muted)]" title={item.model ?? undefined}>
              {item.model && <ModelIcon model={item.model} className="size-3" />}
              {author}
            </span>
            {item.latency_ms != null && <span>· {formatDuration(item.latency_ms)}</span>}
            {tokLabel && (
              <span
                title={
                  item.tokens_out > 0
                    ? `${item.tokens_in.toLocaleString()} in, ${item.tokens_out.toLocaleString()} out${item.cached_tokens > 0 ? `, ${item.cached_tokens.toLocaleString()} from cache` : ""}`
                    : undefined
                }
              >
                · {tokLabel}
              </span>
            )}
            {shortTime && (
              <time dateTime={item.created_at} title={fullTime}>
                · {shortTime}
              </time>
            )}
            {reply && <VoiceReadbackButton messageId={item.id} text={reply} onError={onNotify} />}
            <div data-row-buttons className={`ml-auto ${rowActions(phone || recent || tapped)} group-hover:opacity-100`}>
              {/* A quote leads back to its thread, so there has to be one. */}
              {onForkHere && reply && (
                <button
                  type="button"
                  data-assistant-quote-btn="true"
                  // Pressing a button would clear the selection it is about to quote.
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => {
                    const selected = selectedInReply();
                    quote({ messageId: item.id, text: selected?.messageId === item.id ? selected.text : (phone && passage.current) || firstLine(reply) });
                  }}
                  className={ROW_ACTION}
                  title="Reply to the selected text, or to the start of this message"
                >
                  <CornerDownLeft className="h-3 w-3" />
                  <span>Reply</span>
                </button>
              )}
              {onRegenerate && !(failure && latest) && (
                <button
                  type="button"
                  data-assistant-regen-btn="true"
                  onClick={() => onRegenerate(item.id)}
                  className={ROW_ACTION}
                  title="Ask again"
                >
                  <RotateCcw className="h-3 w-3" />
                  <span>Retry</span>
                </button>
              )}
              {onOtherModel && !(failure && latest) && (
                <button
                  type="button"
                  data-assistant-other-model="true"
                  onClick={() => onOtherModel(item.id)}
                  className={ROW_ACTION}
                  aria-label="Try again with another model"
                  title="Try again with another model"
                >
                  <Shuffle className="h-3 w-3" />
                </button>
              )}
              {onForkHere && (
                <button
                  type="button"
                  data-row-fork-btn="true"
                  onClick={() => onForkHere(item.id)}
                  className={ROW_ACTION}
                  title="Start a new thread from here"
                >
                  <GitFork className="h-3 w-3" />
                  <span>Fork</span>
                </button>
              )}
              {reply && <CopyButton text={told(parts)} title="Copy message" className={ROW_ACTION} />}
            </div>
          </div>
        </PhoneActions>
      )}
    </article>
  );
}
