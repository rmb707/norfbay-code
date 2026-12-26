import { useEffect, useState } from "react";
import { api } from "../api";

/** The daemon closes a turn just after the page hears that it is over. */
const AFTER_MS = 300;

/**
 * A likely next message after this reply, which is null while the thread works or waits. The daemon asks a model for it
 * only when that is turned on in Settings, and once for each reply.
 */
export function useSuggestion(threadId: string | null, replyId: string | null): string | null {
  const [suggested, setSuggested] = useState<{ replyId: string; text: string } | null>(null);
  useEffect(() => {
    if (!threadId || !replyId) return;
    let current = true;
    const timer = window.setTimeout(() => {
      api.suggestReply(threadId).then(
        ({ text }) => current && text && setSuggested({ replyId, text }),
        () => {}, // Nobody asked for it, so nobody misses it.
      );
    }, AFTER_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [threadId, replyId]);
  return suggested && suggested.replyId === replyId ? suggested.text : null;
}
