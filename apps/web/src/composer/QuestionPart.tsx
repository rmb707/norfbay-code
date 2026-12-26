import { Check, ChevronLeft, ChevronRight, X } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { ProposedChange } from "./ProposedChange";
import type { AskedQuestion } from "./useQuestion";

const QUIET_BUTTON =
  "inline-flex h-7 shrink-0 items-center justify-center rounded-full text-[11.5px] text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11";

/** An agent that wants to run or change something says so, then gives the command or the change after an empty line. */
const WISH = /^([^\n]+ (?:wants to|may NB Code) (?:[^\n]*run this command|(change) [^\n]+):)\n\n([\s\S]+)$/;

/** An agent that wants a page opened gives its whole address after an empty line. */
const PAGE = /^([^\n]+ open this page\.[\s\S]*)\n\n(https?:\/\/\S+)$/;

/** The top of the message box while an agent waits for an answer: what it asks, and the answers it suggests. */
export function QuestionPart({ question, onQueueText }: { question: AskedQuestion; /** The text in the box is a message for later. */ onQueueText: () => void }) {
  const { from, among, questions, current, at, last, answers, choose, goTo, close, early, answer } = question;
  const several = questions.length > 1;
  const approval = current.options[0] === "Allow";
  const title = several ? `Question ${at + 1} of ${questions.length}` : approval ? "Needs your approval" : "Question for you";
  const [, wish, change, what] = WISH.exec(current.prompt) ?? [];
  const [, reason, page] = PAGE.exec(current.prompt) ?? [];
  const long = current.options.some((option) => option.length > 38);

  return (
    <section data-question="true" aria-label={from ? `${from.title}: ${title}` : title} className="nb-reveal nb-question-room relative overflow-y-auto border-b border-[var(--border)]/70 px-4 pt-2.5 pb-3">
      <div className="flex items-center gap-1">
        <p aria-live="polite" className="mr-auto flex min-w-0 items-center gap-1.5 text-[11px] font-medium tabular-nums text-[var(--status-input)]">
          <span aria-hidden="true" className="size-1.5 shrink-0 rounded-full bg-[var(--status-input)]" />
          {from && (
            <button type="button" data-question-from="true" title={`Open “${from.title}”`} onClick={from.onOpen} className="min-w-0 truncate rounded text-[12px] font-semibold text-[var(--fg)] hover:underline touch:min-h-11">
              {from.title}
            </button>
          )}
          <span className="shrink-0">{title}</span>
        </p>
        {among && among.of > 1 && (
          <nav aria-label="Threads that ask" className="flex shrink-0 items-center">
            <button type="button" aria-label="The question of the thread before" disabled={among.at === 0} onClick={() => among.go(-1)} className={`${QUIET_BUTTON} w-7 disabled:opacity-35 touch:w-11`}>
              <ChevronLeft className="size-3.5" />
            </button>
            <span data-question-among="true" className="text-[11px] tabular-nums text-[var(--fg-muted)]">
              {among.at + 1} of {among.of}
            </span>
            <button type="button" aria-label="The question of the next thread" disabled={among.at === among.of - 1} onClick={() => among.go(1)} className={`${QUIET_BUTTON} w-7 disabled:opacity-35 touch:w-11`}>
              <ChevronRight className="size-3.5" />
            </button>
          </nav>
        )}
        {several && (
          <nav aria-label="Questions" className="flex shrink-0 items-center">
            {questions.map((q, i) => (
              <button
                key={q.id}
                type="button"
                data-question-step={i}
                onClick={() => goTo(i)}
                title={q.prompt}
                aria-current={i === at ? "step" : undefined}
                aria-label={`Question ${i + 1}${answers[q.id] ? ", answered" : ""}: ${q.prompt}`}
                className="flex h-7 w-5 items-center justify-center touch:h-11 touch:w-7"
              >
                <span
                  className={`h-2 rounded-full transition-[width,background-color] duration-200 ${
                    i === at ? "w-3.5 bg-[var(--status-input)]" : answers[q.id] ? "w-2 bg-[var(--success)]" : "w-2 bg-[var(--fg)]/20"
                  }`}
                />
              </button>
            ))}
          </nav>
        )}
        {!last && (
          <button type="button" data-question-skip="true" onClick={() => goTo(at + 1)} className={`${QUIET_BUTTON} px-2.5`}>
            Skip
          </button>
        )}
        <Tooltip label="Close" hint="Write a normal message instead" shortcut="Esc" side="top">
          <button type="button" data-question-close="true" aria-label="Close the question" onClick={close} className={`${QUIET_BUTTON} -mr-1.5 w-7 touch:w-11`}>
            <X className="size-3.5" />
          </button>
        </Tooltip>
      </div>

      <p dir="auto" className="max-h-[30vh] overflow-y-auto text-[14px] leading-[1.5] font-medium whitespace-pre-wrap text-[var(--fg)] [overflow-wrap:anywhere]">
        {wish ?? reason ?? current.prompt}
      </p>
      {page && (
        <a href={page} target="_blank" rel="noreferrer" className="mt-1 block font-mono text-[12px] leading-relaxed text-[var(--accent)] [overflow-wrap:anywhere] hover:underline">
          {page}
        </a>
      )}
      {change && <ProposedChange text={what} />}
      {wish && !change && (
        <pre tabIndex={0} aria-label="Command" className="mt-1.5 max-h-[30vh] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--bg)]/60 px-3 py-2 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-[var(--fg)] [overflow-wrap:anywhere]">
          {what}
        </pre>
      )}

      {current.options.length > 0 && (
        <div role="group" aria-label="Suggested answers" className={`mt-2.5 gap-1.5 ${long ? "grid sm:grid-cols-2" : "flex flex-wrap"}`}>
          {current.options.map((option, i) => {
            const chosen = answers[current.id] === option;
            return (
              <button
                key={option}
                type="button"
                data-question-option={i}
                aria-pressed={chosen}
                aria-keyshortcuts={`Alt+${i + 1}`}
                onClick={() => choose(option)}
                className={`inline-flex items-center justify-between gap-2 rounded-xl border px-3 py-1.5 text-left text-[12.5px] leading-snug transition active:scale-[0.98] touch:min-h-11 ${
                  chosen
                    ? "border-[var(--status-input)] bg-[var(--status-input-soft)] font-medium text-[var(--fg)]"
                    : approval && i === 0
                    ? "border-transparent bg-[var(--accent)] font-semibold text-[var(--accent-fg)] hover:brightness-110"
                    : "border-[var(--border-strong)] bg-[var(--surface)] text-[var(--fg)] hover:border-[var(--status-input)]/50 hover:bg-[var(--surface-hover)]"
                }`}
              >
                <span className="min-w-0 break-words">
                  {!approval && <span aria-hidden="true" className="mr-2 tabular-nums text-[var(--fg-subtle)]">{i + 1}</span>}
                  {option}
                </span>
                {chosen && <Check aria-hidden="true" className="size-3.5 shrink-0 text-[var(--status-input)]" />}
              </button>
            );
          })}
        </div>
      )}
      {early === "asked" && (
        <div role="alert" data-early-text="true" className="nb-reveal mt-2.5 flex flex-wrap items-center gap-x-2 gap-y-1.5 border-t border-[var(--border)]/70 pt-2.5 text-[12px] text-[var(--fg-muted)]">
          <span className="mr-auto">You began this text before the question. Is it the answer?</span>
          <button type="button" onClick={onQueueText} className={`${QUIET_BUTTON} px-2.5 !text-[var(--fg)]`}>
            Queue it for later
          </button>
          <button type="button" onClick={answer} className={`${QUIET_BUTTON} bg-[var(--surface-hover)] px-3 font-medium !text-[var(--fg)]`}>
            Send as answer
          </button>
        </div>
      )}
    </section>
  );
}
