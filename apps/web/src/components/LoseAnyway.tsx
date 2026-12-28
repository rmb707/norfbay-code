import { useEffect, useState } from "react";
import { AlertTriangle } from "lucide-react";
import { ApiError } from "../api";
import { ActionDialog } from "./ActionDialog";

/** What the daemon answers when it only does something after a yes, and how the person is asked. */
const QUESTIONS: Record<number, { title: string; yes: string }> = {
  // Something that is only in a container would be gone with it.
  428: { title: "Lose this for good?", yes: "Lose it and go on" },
  // Something still works with the folder of a chat that goes into a container, and NB Code doesn't end it.
  423: { title: "Move it anyway?", yes: "Move anyway" },
};

/** A program that may go on, as the daemon names it. */
export type Shown = Record<string, unknown>;

interface Question {
  status: number;
  what: string;
  answer: (yes: boolean) => void;
}

let ask: ((question: Question) => void) | null = null;

/**
 * Does `work`. When the daemon asks for a yes first, the person decides whether it is done anyway. A no is an error that says
 * why nothing happened. Each yes answers one question: `anyway` is one to losing something, and `goesOn` has what the person
 * was shown. When that isn't all by now, they are asked again.
 */
export async function orLose<T>(work: (anyway: boolean, goesOn: Shown[]) => Promise<T>): Promise<T> {
  let anyway = false;
  let goesOn: Shown[] = [];
  for (;;) {
    try {
      return await work(anyway, goesOn);
    } catch (error) {
      if (!(error instanceof ApiError) || !QUESTIONS[error.status] || !ask) throw error;
      const shown = (error.body as { goes_on?: Shown[] } | null)?.goes_on;
      if (error.status === 423 && !shown) throw error;
      const show = ask;
      if (!(await new Promise<boolean>((answer) => show({ status: error.status, what: error.message, answer })))) throw error;
      if (shown) goesOn = shown;
      else anyway = true;
    }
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
  const { title, yes } = QUESTIONS[question.status];
  const answer = (agrees: boolean) => {
    setQuestion(null);
    question.answer(agrees);
  };
  return (
    <ActionDialog
      title={title}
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
          {yes}
        </button>
      }
    >
      <p data-only-in-container="true" className="whitespace-pre-wrap break-words">
        {question.what}
      </p>
    </ActionDialog>
  );
}
