import { useEffect, useReducer } from "react";
import type { Draft } from "./drafts";
import { joinDrafts, toDraft } from "./message";
import { formatAnswers, type Question } from "./questions";
import { addToDraft, changeDraft } from "./useDraft";

export interface OpenQuestion {
  /** Stays the same while the same thing is asked. */
  key: string;
  questions: Question[];
  /** The thread that asks, when it isn't the one in this chat. */
  from?: { title: string; onOpen: () => void };
  /** Its place among the threads that ask something. */
  among?: { at: number; of: number; go: (step: number) => void };
  /** Resolves to whether the answer arrived. */
  onAnswer: (answer: string) => Promise<boolean>;
  onClose: () => void;
}

interface Progress {
  at: number;
  answers: Record<string, string>;
  sent: boolean;
  /** The text in the box was begun before the question came, so it may be meant for something else. */
  early?: "noticed" | "asked";
}

/** How far the questions of each box got. The box itself goes away while another thread loads. */
const started = new Map<string, Progress & Pick<OpenQuestion, "questions"> & Pick<Box, "draftKey">>();

/** The message box this question is answered in: its draft, and what would be sent now. */
interface Box {
  draftKey: string;
  message: string;
  put: (draft: Draft) => void;
  clear: () => void;
}

export type AskedQuestion = NonNullable<ReturnType<typeof useQuestion>>;

/**
 * Lets the message box answer the question an agent asks. What is typed there is the answer, so there is one place to
 * type. The question goes away the moment the answer is sent, and comes back with the text if that fails.
 */
export function useQuestion(open: OpenQuestion | null | undefined, box: Box) {
  const [, redraw] = useReducer((times: number) => times + 1, 0);
  const progress: Progress = started.get(open?.key ?? "") ?? { at: 0, answers: {}, sent: false };

  // Closed, or the agent no longer waits: what was typed for its other questions goes back into the box.
  useEffect(() => {
    for (const [key, { draftKey, questions, at, answers, sent }] of started) {
      if (draftKey !== box.draftKey || key === open?.key) continue;
      started.delete(key);
      const typed = questions.filter(({ id, options }, i) => !sent && i !== at && answers[id] && !options.includes(answers[id]));
      if (typed.length) changeDraft(draftKey, (draft) => joinDrafts(toDraft(typed.map(({ id }) => answers[id]).join("\n\n")), draft));
    }
  });
  useEffect(() => {
    if (!open) return;
    const known = started.get(open.key);
    if (known && (!known.early || box.message)) return;
    started.set(open.key, { ...progress, questions: open.questions, draftKey: box.draftKey, early: box.message ? "noticed" : undefined });
    redraw();
  });
  if (!open || progress.sent) return null;

  const { key, questions, onAnswer } = open;
  const at = Math.min(progress.at, questions.length - 1);
  const current = questions[at];
  const last = at === questions.length - 1;
  const save = (next: Progress) => {
    started.set(key, { ...next, questions, draftKey: box.draftKey });
    redraw();
  };
  const typed = box.message ? { ...progress.answers, [current.id]: box.message } : progress.answers;

  const show = (next: number, answers: Record<string, string>) => {
    save({ at: next, answers, sent: false });
    const { id, options } = questions[next];
    box.clear();
    if (answers[id] && !options.includes(answers[id])) box.put(toDraft(answers[id]));
  };

  /** Goes on to the next question without an answer, or sends them all. */
  const goOn = (answers: Record<string, string>, fromBox: boolean) => {
    const next = questions.findIndex((q, i) => i > at && !answers[q.id]);
    if (next > at) {
      // Text typed before choosing an answer stays, because it was meant for something else.
      if (fromBox || !box.message) show(next, answers);
      else save({ at: next, answers, sent: false, early: "noticed" });
      return;
    }
    save({ at, answers, sent: true });
    if (fromBox) box.clear();
    void onAnswer(formatAnswers(questions, answers)).then((arrived) => {
      if (arrived) return;
      save({ at, answers, sent: false });
      if (fromBox && box.message) addToDraft(box.draftKey, toDraft(box.message));
    });
  };

  return {
    from: open.from,
    among: open.among,
    questions,
    current,
    at,
    last,
    answers: progress.answers,
    /** Whether Enter does something: there is an answer to this question, or to an earlier one and this is the last. */
    ready: Boolean(typed[current.id]) || (last && Object.keys(typed).length > 0),
    answer: () => goOn(typed, true),
    /** Whether Enter should ask first what the text is, and what does that. */
    early: progress.early,
    askAboutText: () => save({ ...progress, early: "asked" }),
    choose: (option: string) => goOn({ ...progress.answers, [current.id]: option }, false),
    /** Shows another question and keeps what is typed for this one. */
    goTo: (next: number) => show(next, typed),
    close: open.onClose,
  };
}
