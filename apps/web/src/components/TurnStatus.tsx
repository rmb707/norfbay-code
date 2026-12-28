import type { StreamingTurn } from "../liveTurn";
import { useSettingUp } from "../actions/settingUp";
import { doingNow, draftWords, SUMS_UP } from "./WorkStep";

/** What the model is doing, next to the thread's title. On a phone there is only room for its colour. */
export function TurnStatus({ turn, dotOnly }: { turn: StreamingTurn; dotOnly: boolean }) {
  const waiting = Boolean(turn.pending_input);
  const settingUp = useSettingUp(turn.threadId);
  const tool = turn.tools.findLast((t) => t.status === "running");
  const label = waiting
    ? "Needs your input"
    : tool
      ? doingNow(tool)
      : turn.drafting === SUMS_UP
        ? draftWords(turn.drafting)
        : turn.text || turn.drafting
          ? "Writing…"
        : settingUp
          ? "Setting up…"
          : "Thinking…";
  const [text, frame, dot] = waiting
    ? ["text-[var(--status-input)]", "border-[var(--status-input)]/45 bg-[var(--status-input-soft)]", "bg-[var(--status-input)]"]
    : ["text-[var(--accent)]", "border-[var(--accent)]/35 bg-[var(--accent-soft)]", "bg-[var(--accent)]"];
  return (
    <span
      data-header-live-working={waiting ? undefined : "true"}
      data-header-needs-input={waiting ? "true" : undefined}
      className={`inline-flex shrink-0 items-center gap-1.5 text-[11px] font-medium ${text} ${
        dotOnly ? "px-1" : `rounded-full border px-2.5 py-0.5 ${frame}`
      }`}
    >
      <span className={`animate-pulse rounded-full ${dotOnly ? "h-2 w-2" : "h-1.5 w-1.5"} ${dot}`} />
      <span className={dotOnly ? "sr-only" : "max-w-[140px] truncate"}>{label}</span>
    </span>
  );
}
