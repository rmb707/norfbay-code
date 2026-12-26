import { useEffect, useRef, useState } from "react";
import { api } from "../api";
import { writtenByPerson } from "../threadTimeline";
import type { TimelineItem } from "../types";
import { loadPromptHistory, type Draft } from "./drafts";
import { EMPTY_DRAFT, hasContent, isFromAgent, toDraft, toMessage } from "./message";

interface Box {
  threadId: string | null;
  /** The part of the conversation that is loaded, oldest first. */
  timeline: TimelineItem[];
  draft: Draft;
  put: (draft: Draft) => void;
}

interface Walk {
  /** Newest first. */
  messages: string[];
  at: number;
  /** The oldest message known, to ask for the ones before it. Null when there are none. */
  oldest: string | null;
  /** What the box held after the last step. Anything else in it is a draft of its own now. */
  shown: string;
  caret: number;
}

function texts(items: TimelineItem[], after?: string): string[] {
  const kept: string[] = after === undefined ? [] : [after];
  for (const item of items) {
    const text = item.content.trim();
    if (writtenByPerson(item) && !isFromAgent(text) && text && text !== kept.at(-1)) kept.push(text);
  }
  return after === undefined ? kept : kept.slice(1);
}

/** ↑ in an empty message box brings back what was sent in this thread, message by message, and ↓ goes forward again. */
export function useRecall(box: Box) {
  const walk = useRef<Walk | null>(null);
  const [place, setPlace] = useState(0);
  const boxRef = useRef(box);
  boxRef.current = box;
  useEffect(() => {
    walk.current = null;
    setPlace(0);
  }, [box.threadId]);

  const begin = (): Walk => {
    const sent = box.timeline.filter((item) => item.role === "user").reverse();
    // A new thread has nothing to bring back yet, so there it is what was sent elsewhere.
    const messages = sent.length > 0 ? texts(sent) : loadPromptHistory();
    return { messages, at: -1, oldest: sent.at(-1)?.id ?? null, shown: "", caret: 0 };
  };

  const show = (now: Walk, at: number) => {
    const draft = at < 0 ? EMPTY_DRAFT : toDraft(now.messages[at]);
    walk.current = at < 0 ? null : { ...now, at, shown: toMessage(draft), caret: draft.text.length };
    setPlace(at + 1);
    boxRef.current.put(draft);
  };

  const loadOlder = async (now: Walk): Promise<Walk> => {
    const { threadId } = boxRef.current;
    let { oldest, messages } = now;
    while (threadId && oldest && messages.length === now.messages.length) {
      const older = (await api.sentMessages(threadId, oldest)).messages;
      messages = [...messages, ...texts(older, messages.at(-1) ?? "")];
      oldest = older.at(-1)?.id ?? null;
    }
    return { ...now, messages, oldest };
  };

  /** Whether this key moved through the messages. */
  const onKey = (e: React.KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if (e.shiftKey || e.metaKey || e.ctrlKey || e.altKey) return false;
    const el = e.currentTarget;
    const now = walk.current?.shown === toMessage(box.draft) ? walk.current : null;
    if (e.key === "Escape" && now) {
      show(now, -1);
    } else if (e.key === "ArrowUp" && (now || !hasContent(box.draft))) {
      const caret = el.selectionStart;
      // The caret stands at the end of what was brought back. Moved from there, ↑ goes up a line first.
      if (now && caret !== now.caret && box.draft.text.slice(0, caret).includes("\n")) return false;
      const from = now ?? begin();
      if (from.at + 1 < from.messages.length) show(from, from.at + 1);
      else if (from.oldest && box.threadId) {
        const { threadId } = box;
        void loadOlder(from).then(
          (more) => {
            const { draft, threadId: open } = boxRef.current;
            if (open !== threadId || toMessage(draft) !== from.shown) return;
            if (more.at + 1 < more.messages.length) show(more, more.at + 1);
            else walk.current = from.at < 0 ? null : more;
          },
          () => {}, // ↑ again tries again.
        );
      } else if (!now) return false;
    } else if (e.key === "ArrowDown" && now) {
      if (el.selectionStart !== now.caret && box.draft.text.slice(el.selectionEnd).includes("\n")) return false;
      show(now, now.at - 1);
    } else return false;
    e.preventDefault();
    e.stopPropagation();
    return true;
  };

  /** Which message is in the box, counted back from the newest. 0 when it is a draft of its own. */
  return { onKey, place: walk.current?.shown === toMessage(box.draft) ? place : 0 };
}
