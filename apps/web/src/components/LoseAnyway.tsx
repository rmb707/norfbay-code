import { useEffect, useState } from "react";
import { AlertTriangle } from "lucide-react";
import { ApiError } from "../api";
import { ActionDialog } from "./ActionDialog";

/** What the daemon answers when something that is only in a container would be gone with it. */
const NEEDS_A_YES = 428;

interface Question {
  what: string;
  answer: (yes: boolean) => void;
}

let ask: ((question: Question) => void) | null = null;

/** Does `work`. When something would be lost with it, the person decides whether it is done anyway. A no is an error that says why nothing happened. */
export async function orLose<T>(work: (anyway: boolean) => Promise<T>): Promise<T> {
  try {
    return await work(false);
  } catch (error) {
    if (!(error instanceof ApiError) || error.status !== NEEDS_A_YES || !ask) throw error;
    const show = ask;
    if (await new Promise<boolean>((answer) => show({ what: error.message, answer }))) return work(true);
    throw error;
  }
}

/** The question of `orLose`. The app shows it once, above everything else. */
export function LoseAnyway() {
  const [question, setQuestion] = useState<Question | null>(null);
  useEffect(() => {
    ask = setQuestion;
    return () => {
      ask = null;
    };
  }, []);
  if (!question) return null;
  const answer = (yes: boolean) => {
    setQuestion(null);
    question.answer(yes);
  };
  return (
    <ActionDialog
      title="Lose this for good?"
      icon={<AlertTriangle className="h-4 w-4 text-[var(--danger)]" />}
      busy={false}
      onClose={() => answer(false)}
      footer={
        <button
          type="button"
          data-lose-anyway="true"
          onClick={() => answer(true)}
          className="h-8 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)]"
        >
          Lose it and go on
        </button>
      }
    >
      <p data-only-in-container="true" className="whitespace-pre-wrap break-words">
        {question.what}
      </p>
    </ActionDialog>
  );
}
