import { Check, ChevronUp, CircleSlash, Loader2, Pause, Play, Target, X } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import { formatDuration } from "../modelLabels";
import type { Goal } from "../types";
import { Tooltip } from "./Tooltip";

const TURN_LIMITS = [5, 10, 20, 50, 100];
const TIME_LIMITS = [30, 60, 120, 240, 480];

const turns = (n: number) => `${n} turn${n === 1 ? "" : "s"}`;
const minutes = (n: number) => (n % 60 ? `${n} minutes` : `${n / 60} hour${n === 60 ? "" : "s"}`);

const ICON_BUTTON =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-muted)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:size-11";
const TEXT_BUTTON =
  "h-8 rounded-lg px-3 text-[12px] font-medium text-[var(--fg-muted)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11";

type State = "working" | "checking" | "waiting" | Exclude<Goal["status"], "active">;

const TITLES: Record<State, string> = {
  working: "Goal",
  checking: "Checking the goal",
  waiting: "The goal needs you",
  paused: "Goal paused",
  met: "Goal met",
  impossible: "The goal can't be reached",
};

const COLORS: Record<State, string> = {
  working: "text-[var(--accent)]",
  checking: "text-[var(--accent)]",
  waiting: "text-[var(--status-input)]",
  paused: "text-[var(--fg-subtle)]",
  met: "text-[var(--success)]",
  impossible: "text-[var(--warning)]",
};

function StateIcon({ state }: { state: State }) {
  const className = `size-3.5 shrink-0 ${COLORS[state]}`;
  if (state === "checking") return <Loader2 aria-hidden className={`${className} motion-safe:animate-spin`} />;
  const Icon = state === "met" ? Check : state === "paused" ? Pause : state === "impossible" ? CircleSlash : Target;
  return <Icon aria-hidden className={className} />;
}

/** The time a goal has been worked on, kept up while it goes on. */
function useTimeSpent(goal: Goal): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (goal.ended_at) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 10_000);
    return () => window.clearInterval(timer);
  }, [goal.ended_at, goal.started_at]);
  return Math.max(0, (goal.ended_at ? Date.parse(goal.ended_at) : now) - Date.parse(goal.started_at));
}

/** One line above the message box: what the agent works towards and how far it is. */
export function GoalLine({
  goal,
  running,
  onAct,
  onLimit,
  onEdit,
}: {
  goal: Goal;
  /** The agent is at work on this thread. */
  running: boolean;
  onAct: (what: "pause" | "resume" | "clear") => void;
  onLimit: (limit: { max_turns?: number; max_minutes?: number }) => void;
  /** Puts the goal back in the message box. */
  onEdit: () => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const spent = useTimeSpent(goal);
  const active = goal.status === "active";
  const state: State = goal.status !== "active" ? goal.status : running ? "working" : goal.waiting ? "waiting" : "checking";
  const time = spent < 60_000 ? "" : formatDuration(spent).replace(/ \d+s$/, "");
  const progress = active ? `Turn ${Math.min(goal.turns + 1, goal.max_turns)} of ${goal.max_turns}` : turns(goal.turns);
  const act = (what: "pause" | "resume" | "clear") => {
    setOpen(false);
    onAct(what);
  };

  return (
    <div ref={wrapRef} data-goal-line={state} className="nb-reveal relative">
      <span role="status" className="sr-only">
        {`${TITLES[state]}. ${progress}`}
      </span>
      <div className="nb-glass-chip flex items-center gap-1 rounded-2xl py-0.5 pr-1 pl-1 text-[12px]">
        <button
          ref={triggerRef}
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-label={`${TITLES[state]}: ${goal.text}. ${progress}. Show details`}
          onClick={() => setOpen(!open)}
          className="flex h-7 min-w-0 flex-1 items-center gap-2 rounded-xl px-2 text-left transition-colors hover:bg-[var(--surface-hover)] touch:h-11"
        >
          <StateIcon state={state} />
          {state !== "working" && state !== "checking" && (
            <span className={`shrink-0 font-medium ${COLORS[state]}`}>{TITLES[state]}</span>
          )}
          <span dir="auto" className="min-w-0 flex-1 truncate text-[var(--fg)] touch:line-clamp-2 touch:leading-tight touch:whitespace-normal">
            {goal.text.split("\n")[0]}
          </span>
          <span className={`shrink-0 tabular-nums text-[11px] text-[var(--fg-subtle)] ${active ? "" : "max-sm:hidden"}`}>
            {state === "checking" ? "Checking…" : progress}
            {time && <span className="max-sm:hidden"> · {time}</span>}
          </span>
          <ChevronUp aria-hidden className={`size-3 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "" : "rotate-180"}`} />
        </button>
        {active ? (
          <Tooltip label="Pause the goal" hint="The turn that runs is finished first" side="top">
            <button type="button" aria-label="Pause the goal" onClick={() => act("pause")} className={ICON_BUTTON}>
              <Pause className="size-3.5" />
            </button>
          </Tooltip>
        ) : goal.status === "paused" ? (
          <Tooltip label="Resume the goal" hint={`For up to ${turns(goal.max_turns)} more`} side="top">
            <button type="button" aria-label="Resume the goal" onClick={() => act("resume")} className={ICON_BUTTON}>
              <Play className="size-3.5" />
            </button>
          </Tooltip>
        ) : null}
        {!active && (
          <Tooltip label="Clear the goal" side="top">
            <button type="button" aria-label="Clear the goal" onClick={() => act("clear")} className={ICON_BUTTON}>
              <X className="size-3.5" />
            </button>
          </Tooltip>
        )}
      </div>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="dialog"
          aria-label="Goal"
          className="nb-pop nb-glass-popover absolute inset-x-0 bottom-full z-50 mb-2 rounded-2xl p-4 text-[12.5px]"
        >
          <p dir="auto" className="max-h-40 overflow-y-auto whitespace-pre-wrap text-[13.5px] leading-relaxed text-[var(--fg)] [overflow-wrap:anywhere]">
            {goal.text}
          </p>
          <p dir="auto" className="mt-2 leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
            {goal.note ? (state === "working" ? `Last check: ${goal.note}` : goal.note) : "Checked after each turn, from what the agent shows."}
          </p>
          {(active || goal.status === "paused") && (
            <p className="mt-3 flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[var(--fg-muted)]">
              Stops after
              <Limit label="Most turns" value={goal.max_turns} options={TURN_LIMITS} words={turns} onPick={(max_turns) => onLimit({ max_turns })} />
              or
              <Limit label="Longest time" value={goal.max_minutes} options={TIME_LIMITS} words={minutes} onPick={(max_minutes) => onLimit({ max_minutes })} />
              <span className="text-[11.5px] text-[var(--fg-subtle)]">A turn that has begun is finished.</span>
            </p>
          )}
          <div className="mt-3 flex flex-wrap items-center gap-1 -mb-1 -ml-3">
            {active && <button type="button" onClick={() => act("pause")} className={TEXT_BUTTON}>Pause</button>}
            {(goal.status === "paused" || goal.status === "impossible") && (
              <button type="button" onClick={() => act("resume")} className={TEXT_BUTTON}>Resume</button>
            )}
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                onEdit();
              }}
              className={TEXT_BUTTON}
            >
              Change goal
            </button>
            <button type="button" onClick={() => act("clear")} className={TEXT_BUTTON}>Clear goal</button>
          </div>
        </div>
      )}
    </div>
  );
}

function Limit({
  label,
  value,
  options,
  words,
  onPick,
}: {
  label: string;
  value: number;
  options: number[];
  words: (n: number) => string;
  onPick: (n: number) => void;
}) {
  const all = options.includes(value) ? options : [...options, value].sort((a, b) => a - b);
  return (
    <select
      aria-label={label}
      value={value}
      onChange={(e) => onPick(Number(e.target.value))}
      className="h-7 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-1.5 tabular-nums text-[12px] text-[var(--fg)] touch:h-11"
    >
      {all.map((n) => (
        <option key={n} value={n}>
          {words(n)}
        </option>
      ))}
    </select>
  );
}

/** The marks a goal leaves in the conversation: what a check missed, and how it ended. */
export function GoalDivider({ text, status, turnCount, seconds }: { text: string; status?: Goal["status"]; turnCount?: number; seconds?: number }) {
  const facts: ReactNode =
    status && turnCount !== undefined ? ` · ${turns(turnCount)}${seconds ? ` · ${formatDuration(seconds * 1000)}` : ""}` : null;
  return (
    <div data-goal-mark={status ?? "check"} className="flex items-center gap-3 py-1.5 text-[11.5px] text-[var(--fg-subtle)]">
      <div className="h-px min-w-4 flex-1 bg-[var(--border)]/70" />
      <span className="flex max-w-[min(560px,80%)] items-start gap-1.5">
        <span className="mt-px">
          <StateIcon state={status && status !== "active" ? status : "working"} />
        </span>
        <span dir="auto" className="[overflow-wrap:anywhere]">
          <span className={status === "met" ? "text-[var(--fg-muted)]" : undefined}>{text}</span>
          {facts && <span className="tabular-nums">{facts}</span>}
        </span>
      </span>
      <div className="h-px min-w-4 flex-1 bg-[var(--border)]/70" />
    </div>
  );
}
