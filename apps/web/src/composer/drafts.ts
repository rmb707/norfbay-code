/** Unsent messages, one per thread or project, kept on this device until they are sent. */
import { commentsOf, type ReviewComment } from "../review/comments";
import { pageNotesOf, type PageNote } from "../browser/pageNotes";
import { hasContent } from "./message";

export interface ComposerAttachment {
  id: string;
  filename: string;
  mime_type: string;
  path: string;
  preview_url: string;
  is_image: boolean;
  uploading?: boolean;
}

/** A long paste, shown as a chip instead of filling the box. */
export interface PastedSnippet {
  id: string;
  label: string;
  lines: number;
  content: string;
}

/** A passage of an earlier message that this one is about. */
export interface Quote {
  id: string;
  threadId: string;
  messageId: string;
  text: string;
  note: string;
}

/** What an `@Label` in the text stands for, such as another thread. Files need none: their path is the label. */
export interface Mention {
  label: string;
  href: string;
}

export interface Draft {
  text: string;
  attachments: ComposerAttachment[];
  snippets: PastedSnippet[];
  quotes: Quote[];
  mentions: Mention[];
  /** Remarks on the code. The views of the code change them as well, so `review/comments` keeps them. */
  comments: ReviewComment[];
  /** Remarks on things on a page. The browser panel adds them, so `browser/pageNotes` keeps them. */
  notes: PageNote[];
  /** Taken out of the queue to edit it, so sending puts it back there. */
  queued?: boolean;
}

const DRAFTS_KEY = "nb-code-drafts:v1";
const HISTORY_KEY = "nb-code-prompt-history:v1";
const DRAFTS_KEPT = 400;
const PROMPTS_KEPT = 60;
const SAVE_AFTER_MS = 200;

/** Changes not written to storage yet, or that the browser refused because they are too large. */
const pending = new Map<string, Draft>();
let saveTimer: number | undefined;

/** True for the note NB Code sends itself after a restart, which is never something a person typed. */
export function isResumeNote(raw: string): boolean {
  return /^(?:Resuming active work after |(?:Updated to v[\d.]+|The update to v[\d.]+ did not work|NB Code restarted)\. The work goes on\.|\[System:\s*NB Code )/i.test(raw.trim());
}

function readStore(): Record<string, Partial<Draft>> {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "{}");
    return raw && typeof raw === "object" ? (raw as Record<string, Partial<Draft>>) : {};
  } catch {
    return {};
  }
}

function writePending() {
  window.clearTimeout(saveTimer);
  if (pending.size === 0) return;
  const store = readStore();
  for (const [key, draft] of pending) {
    // Taking the entry out first keeps the newest drafts last, so the oldest are the ones dropped.
    delete store[key];
    if (draft.text || hasContent(draft)) store[key] = draft;
  }
  for (const old of Object.keys(store).slice(0, -DRAFTS_KEPT)) delete store[old];
  try {
    localStorage.setItem(DRAFTS_KEY, JSON.stringify(store));
    pending.clear();
  } catch {
    // Storage is full or blocked: `pending` still has them until the window closes.
  }
}

// Phones close a page without `beforeunload`, but always hide it first.
window.addEventListener("pagehide", writePending);
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") writePending();
});

export function loadDraft(key: string): Draft {
  const { text, attachments, snippets, quotes, mentions, queued } = pending.get(key) ?? readStore()[key] ?? {};
  return {
    text: typeof text === "string" && !isResumeNote(text) ? text : "",
    attachments: attachments ?? [],
    snippets: snippets ?? [],
    quotes: quotes ?? [],
    mentions: mentions ?? [],
    comments: commentsOf(key),
    notes: pageNotesOf(key),
    queued,
  };
}

export function isEmptyDraft(key: string): boolean {
  const draft = loadDraft(key);
  return !draft.text && !hasContent(draft);
}

/** Keeps a draft right away, without its comments and notes, and writes it to storage shortly after. */
export function saveDraft(key: string, draft: Draft): void {
  pending.set(key, { ...draft, comments: [], notes: [], attachments: draft.attachments.filter((a) => a.path && !a.uploading) });
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(writePending, SAVE_AFTER_MS);
}

export function loadPromptHistory(): string[] {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(HISTORY_KEY) || "[]");
    return Array.isArray(raw)
      ? raw.filter((x): x is string => typeof x === "string" && x.trim().length > 0 && !isResumeNote(x))
      : [];
  } catch {
    return [];
  }
}

/** Remembers a sent message for ↑, newest first, and returns the updated list. */
export function rememberPrompt(prompt: string): string[] {
  const clean = prompt.trim();
  const past = loadPromptHistory();
  if (!clean || isResumeNote(clean)) return past;
  const next = [clean, ...past.filter((p) => p !== clean)].slice(0, PROMPTS_KEPT);
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(next));
  } catch {
    // Only this window's list is lost.
  }
  return next;
}
