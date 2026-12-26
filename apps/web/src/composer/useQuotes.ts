import { useEffect, useRef } from "react";
import { paint, rangesIn } from "../components/ThreadFindBar";
import type { Quote } from "./drafts";
import { QUOTE_EVENT, SHOW_QUOTE_EVENT, type QuoteRequest } from "./quotes";
import { changeDraft } from "./useDraft";

const MARKED_FOR_MS = 2600;
const LOOKS_FOR_MS = 8000;

/** The quoted words, wherever the lines break on the page. */
function passage(text: string): RegExp {
  const words = text.replace(/ …$/, "").split(/\s+/).filter(Boolean);
  return new RegExp(words.map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("\\s*"), "g");
}

interface Places {
  threadId: string | null;
  /** Opens the thread and brings the message onto the page. */
  openMessage: (threadId: string, messageId: string) => void;
  /** Scrolls to these words. */
  show: (range: Range) => void;
}

/** Puts quoted words in the message box, and shows where a quote is from. */
export function useQuotes(places: Places) {
  const ref = useRef(places);
  ref.current = places;

  useEffect(() => {
    let frame = 0;
    let timer = 0;
    const onQuote = (e: Event) => {
      const { messageId, text, ask } = (e as CustomEvent<QuoteRequest>).detail;
      const { threadId } = ref.current;
      if (!threadId) return;
      const quote: Quote = { id: `quote-${Date.now()}`, threadId, messageId, text, note: "" };
      changeDraft(threadId, (draft) => ({
        ...draft,
        quotes: [...draft.quotes, quote],
        text: ask && !/^\/btw\b/i.test(draft.text) ? `/btw ${draft.text}` : draft.text,
      }));
    };
    const onShow = (e: Event) => {
      const { threadId, messageId, text } = (e as CustomEvent<Quote>).detail;
      ref.current.openMessage(threadId, messageId);
      const wanted = passage(text);
      const until = Date.now() + LOOKS_FOR_MS;
      window.cancelAnimationFrame(frame);
      // The message may have to be loaded first.
      const look = () => {
        const row = document.querySelector(`[data-timeline-item-id="${CSS.escape(messageId)}"]`);
        const body = row?.querySelector("[data-message-text]");
        if (!row || !body) {
          if (Date.now() < until) frame = window.requestAnimationFrame(look);
          return;
        }
        const [range] = rangesIn(row, wanted);
        if (!range) return; // Edited or shown differently since: the message itself is on screen.
        paint("nb-find-current", [range]);
        ref.current.show(range);
        window.clearTimeout(timer);
        timer = window.setTimeout(() => paint("nb-find-current", []), MARKED_FOR_MS);
      };
      frame = window.requestAnimationFrame(look);
    };
    window.addEventListener(QUOTE_EVENT, onQuote);
    window.addEventListener(SHOW_QUOTE_EVENT, onShow);
    return () => {
      window.cancelAnimationFrame(frame);
      window.clearTimeout(timer);
      window.removeEventListener(QUOTE_EVENT, onQuote);
      window.removeEventListener(SHOW_QUOTE_EVENT, onShow);
    };
  }, []);
}
