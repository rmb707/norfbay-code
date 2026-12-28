import { useState } from "react";
import { api, errorText } from "../api";
import { extractQuestionsFromMessage } from "../composer/questions";
import type { OpenQuestion } from "../composer/useQuestion";
import { askedByLed } from "../led";
import type { useNotify } from "./useNotify";
import type { useWorkspaceData } from "./useWorkspaceData";
import type { useTurns } from "./useTurns";
import type { useShownThread } from "./useShownThread";
import type { useTimeline } from "./useTimeline";
import type { useRoute } from "./useRoute";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";
import type { useSend } from "./useSend";
import type { useRowHandlers } from "./useRowHandlers";

/** What agents ask, and handing them the answer. */
export function useQuestions({
  notify, editTreeThread, turnsRef, setTurn, activeThread, timeline, turnRunning, activeStreaming, led, activeThreadTreeNode,
  refreshShown, openById, handleSend, composerOn,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useWorkspaceData>, "editTreeThread"> &
  Pick<ReturnType<typeof useTurns>, "turnsRef" | "setTurn"> &
  Pick<ReturnType<typeof useShownThread>, "activeThread"> &
  Pick<ReturnType<typeof useTimeline>, "timeline" | "turnRunning" | "activeStreaming" | "led"> &
  Pick<ReturnType<typeof useRoute>, "activeThreadTreeNode"> &
  Pick<ReturnType<typeof useRefresh>, "refreshShown"> &
  Pick<ReturnType<typeof useNavigation>, "openById"> &
  Pick<ReturnType<typeof useSend>, "handleSend"> &
  Pick<ReturnType<typeof useRowHandlers>, "composerOn">) {
  /** The last question the person closed or answered. */
  const [closedQuestion, setClosedQuestion] = useState<string | null>(null);
  /** The same for the threads under this one, and which of their questions shows. */
  const [answeredLed, setAnsweredLed] = useState<ReadonlySet<string>>(new Set());
  const [ledAt, setLedAt] = useState(0);

  const lastReply = () => timeline.findLast((item) => item.role === "assistant" && item.content.trim());
  /** What the agent asks now: in the middle of its turn, or at the end of its last reply. */
  const questionFor = (thread: typeof activeThread): OpenQuestion | null => {
    if (!thread) return null;
    const asked = turnRunning ? activeStreaming?.pending_input : null;
    if (asked) {
      const { request_id, question, options, placeholder } = asked;
      const key = `turn:${request_id}`;
      if (key === closedQuestion) return null;
      // A question with set answers, such as an agent's request to run a command, is shown as it came.
      const several = options.length > 0 ? [] : extractQuestionsFromMessage(question);
      return {
        key,
        questions: several.length > 1 ? several : [{ id: request_id, prompt: question, options, placeholder }],
        onClose: () => setClosedQuestion(key),
        onAnswer: (answer) => answerTurn(thread.id, { requestId: request_id }, answer),
      };
    }
    const reply = turnRunning || activeThreadTreeNode?.live_status !== "input" ? null : lastReply();
    const questions = reply ? extractQuestionsFromMessage(reply.content) : [];
    const key = `reply:${reply?.id}`;
    if (questions.length === 0 || key === closedQuestion) return questionOfLed();
    return {
      key,
      questions,
      onClose: () => {
        setClosedQuestion(key);
        composerOn.onDismissNeedsInput?.();
      },
      onAnswer: async (answer) => {
        setClosedQuestion(key);
        await handleSend(answer);
        return true;
      },
    };
  };

  /** What the threads under this one ask, one after the other. */
  const questionOfLed = (): OpenQuestion | null => {
    const waiting = askedByLed(led).filter(({ key }) => !answeredLed.has(key));
    const at = Math.min(ledAt, waiting.length - 1);
    if (at < 0) return null;
    const { key, thread, questions, requestId, replyId } = waiting[at];
    const settle = (done: boolean) => setAnsweredLed((before) => new Set(done ? [...before, key] : [...before].filter((other) => other !== key)));
    return {
      key,
      questions,
      from: { title: thread.title, onOpen: () => openById(thread.id) },
      among: { at, of: waiting.length, go: (step) => setLedAt(at + step) },
      onClose: () => settle(true),
      onAnswer: async (answer) => {
        settle(true);
        const arrived = await answerTurn(thread.id, { requestId, replyId }, answer);
        if (!arrived) settle(false);
        return arrived;
      },
    };
  };

  /** Hands an answer to an agent that waits for it in the middle of its turn, or with its next message. */
  const answerTurn = async (threadId: string, { requestId, replyId }: { requestId?: string; replyId?: string }, answer: string): Promise<boolean> => {
    try {
      await api.submitThreadInput(threadId, { answer, request_id: requestId, reply_id: requestId ? undefined : replyId });
      const turn = turnsRef.current[threadId];
      if (turn?.pending_input && turn.pending_input.request_id === requestId) setTurn(threadId, { ...turn, pending_input: null });
      editTreeThread(threadId, { live_status: "working", live_detail: "Continuing with your answer…" });
      return true;
    } catch (e) {
      notify(`Could not send the answer: ${errorText(e)}`, { tone: "danger" });
      return false;
    } finally {
      void refreshShown();
    }
  };

  return { closedQuestion, lastReply, questionFor, answerTurn };
}
