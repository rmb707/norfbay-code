import type { Quote } from "./drafts";

const MAX_QUOTE_CHARS = 4000;

/** Asks the app to add a quote to the message box. `ask` starts a side question about it. */
export const QUOTE_EVENT = "nb-quote";
/** Asks the app to show the message a quote is from, with the passage marked. */
export const SHOW_QUOTE_EVENT = "nb-show-quote";

export interface QuoteRequest {
  messageId: string;
  text: string;
  ask?: boolean;
}

export function quote({ messageId, text, ask }: QuoteRequest): void {
  const passage = text.trim().replace(/\n{3,}/g, "\n\n");
  const short = passage.length > MAX_QUOTE_CHARS ? `${passage.slice(0, MAX_QUOTE_CHARS).trimEnd()} …` : passage;
  window.dispatchEvent(new CustomEvent<QuoteRequest>(QUOTE_EVENT, { detail: { messageId, text: short, ask } }));
}

export function showQuote(it: Quote): void {
  window.dispatchEvent(new CustomEvent<Quote>(SHOW_QUOTE_EVENT, { detail: it }));
}

/** The words selected in a reply, or null when nothing is, or when the selection leaves the reply. */
export function selectedInReply(): { row: HTMLElement; messageId: string; text: string; range: Range } | null {
  const selection = window.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
  const inText = (node: Node | null) => (node instanceof Element ? node : node?.parentElement)?.closest<HTMLElement>("[data-reply] [data-message-text]");
  const range = selection.getRangeAt(0);
  const start = inText(range.startContainer);
  if (!start) return null;
  // Selecting a whole paragraph often ends right before the next thing on the page.
  const end = inText(range.endContainer) ?? (range.endOffset === 0 ? start : null);
  const row = start.closest<HTMLElement>("[data-timeline-item-id]");
  const text = selection.toString().trim();
  if (end !== start || !row || !text) return null;
  return { row, messageId: row.dataset.timelineItemId!, text, range };
}
