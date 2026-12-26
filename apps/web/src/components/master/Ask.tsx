import { useState } from "react";
import { errorText } from "../../api";
import { formatAnswers, type Question } from "../../composer/questions";
import type { Need } from "../../led";
import { retryThread } from "../../masterApi";
import { ApprovalReason } from "../ApprovalReason";
import { FIELD, PRIMARY, SECONDARY } from "../SettingsRows";
import { useDeck } from "./deck";

const BUTTON = "touch:min-h-11";

function Questions({ questions, onAnswer }: { questions: Question[]; onAnswer: (answer: string) => void }) {
  const [answers, setAnswers] = useState<Record<string, string>>({});
  const one = questions.length === 1;
  const all = questions.every((question) => answers[question.id]?.trim());
  const send = (
    <button type="submit" data-need-send="true" disabled={!all} className={`${PRIMARY} ${BUTTON} !py-1 text-[11px]`}>
      {one ? "Answer" : "Send answers"}
    </button>
  );
  return (
    <form
      className="space-y-1.5"
      onSubmit={(e) => {
        e.preventDefault();
        if (all) onAnswer(formatAnswers(questions, answers));
      }}
    >
      {questions.map((question) => (
        <div key={question.id} className="space-y-1">
          <p className="text-[11.5px] text-[var(--fg)] [overflow-wrap:anywhere] touch:text-[13px]">{question.prompt}</p>
          {question.options.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {question.options.map((option, i) => (
                <button
                  key={option}
                  type="button"
                  data-need-option={i}
                  aria-pressed={answers[question.id] === option}
                  onClick={() => (one ? onAnswer(option) : setAnswers({ ...answers, [question.id]: option }))}
                  className={`${SECONDARY} ${BUTTON} !px-2 !py-1 aria-pressed:border-[var(--accent)] aria-pressed:bg-[var(--accent-soft)]`}
                >
                  {option}
                </button>
              ))}
            </div>
          )}
          <div className="flex gap-1.5">
            <input
              data-need-answer="true"
              aria-label={`Answer to: ${question.prompt}`}
              placeholder={question.placeholder || (question.options.length > 0 ? "Or your own answer" : "Your answer")}
              value={answers[question.id] ?? ""}
              onChange={(e) => setAnswers({ ...answers, [question.id]: e.target.value })}
              className={`${FIELD} flex-1 touch:h-11`}
            />
            {one && send}
          </div>
        </div>
      ))}
      {!one && send}
    </form>
  );
}

/** What a thread waits for, to be settled right here. */
export function Ask({ need, onSettled }: { need: Need; onSettled: () => void }) {
  const { onAnswer, onDecide, onNotify } = useDeck();
  const { tn, approvals, question, failed } = need;
  const [trying, setTrying] = useState(false);
  const retry = async () => {
    setTrying(true);
    try {
      await retryThread(tn.thread.id);
    } catch (e) {
      onNotify(`Could not try again: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setTrying(false);
    }
  };
  if (!approvals.length && !question && !failed) return null;
  return (
    <div className="mb-1.5 ml-6 space-y-1.5 pr-1">
      {approvals.map((approval) => (
        <div key={approval.id} data-need-approval={approval.id} className="rounded-lg border border-[var(--warning)]/40 bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] p-2">
          <p className="text-[11.5px] text-[var(--fg)] [overflow-wrap:anywhere]">
            <ApprovalReason text={approval.reason} />
          </p>
          <div className="mt-1.5 flex gap-1.5">
            <button type="button" data-need-approve={approval.id} onClick={() => void onDecide(approval.id, true).then(onSettled)} className={`${PRIMARY} ${BUTTON} !py-1 text-[11px]`}>
              Approve
            </button>
            <button type="button" data-need-deny={approval.id} onClick={() => void onDecide(approval.id, false).then(onSettled)} className={`${SECONDARY} ${BUTTON} !py-1`}>
              Deny
            </button>
          </div>
        </div>
      ))}
      {question && <Questions key={question.key} questions={question.questions} onAnswer={(answer) => void onAnswer(tn.thread.id, question.requestId, answer)} />}
      {failed && (
        <div className="space-y-1">
          {tn.live_detail && <p className="line-clamp-3 text-[11.5px] text-[var(--danger)] [overflow-wrap:anywhere]">{tn.live_detail}</p>}
          <button type="button" data-need-retry={tn.thread.id} disabled={trying} onClick={() => void retry()} className={`${SECONDARY} ${BUTTON} !py-1`}>
            Retry
          </button>
        </div>
      )}
    </div>
  );
}
