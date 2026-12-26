import { useState } from "react";
import { ChevronDown, FileText, Folder, Loader2, MessageSquare, Paperclip, TextQuote, X } from "lucide-react";
import { NoteChip, NoteDetails } from "../browser/NoteChips";
import { removePageNote } from "../browser/pageNotes";
import { CommentList } from "../review/CommentList";
import { keyed } from "../key";
import type { ComposerAttachment, Draft, PastedSnippet, Quote } from "./drafts";
import { FOLDER } from "./message";
import { showQuote } from "./quotes";

const CHIP =
  "nb-reveal inline-flex max-w-full shrink-0 items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/90 py-1 pr-1 pl-1.5 text-[11.5px] text-[var(--fg)]";
const TILE = "flex h-8 w-8 shrink-0 items-center justify-center rounded-lg";

function RemoveButton({ name, onClick }: { name: string; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-label={`Remove ${name}`}
      onClick={onClick}
      className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-10 touch:w-10"
    >
      <X className="h-3 w-3" />
    </button>
  );
}

function Thumbnail({ file }: { file: ComposerAttachment }) {
  const [broken, setBroken] = useState("");
  // A browser that can't draw the format (HEIC, for one) falls back to the icon.
  if (file.is_image && file.preview_url && broken !== file.preview_url) {
    return (
      <img
        src={keyed(file.preview_url)}
        alt=""
        onError={() => setBroken(file.preview_url)}
        className="h-8 w-8 shrink-0 rounded-lg object-cover"
      />
    );
  }
  if (file.mime_type === "application/pdf" || /\.pdf$/i.test(file.filename)) {
    return <span className={`${TILE} bg-[var(--danger)]/15 text-[10px] font-bold text-[var(--danger)]`}>PDF</span>;
  }
  return (
    <span className={`${TILE} bg-[var(--surface-active)] text-[var(--fg-muted)]`}>
      {file.mime_type === FOLDER ? <Folder className="h-3.5 w-3.5" /> : <Paperclip className="h-3.5 w-3.5" />}
    </span>
  );
}

function QuoteRow({ quote, onNote, onRemove, onDone }: { quote: Quote; onNote: (note: string) => void; onRemove: () => void; onDone: () => void }) {
  return (
    <div
      data-quote-chip={quote.messageId}
      className="nb-reveal flex min-w-0 items-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/90 py-1 pr-1 pl-2.5 text-[12px] max-sm:flex-wrap"
    >
      <button
        type="button"
        title="Show where this is from"
        onClick={() => showQuote(quote)}
        className="flex min-w-0 shrink items-center gap-2 text-left text-[var(--fg-muted)] transition-colors hover:text-[var(--fg)] max-sm:flex-1 sm:max-w-[52%] touch:min-h-10"
      >
        <TextQuote aria-hidden className="size-3.5 shrink-0 text-[var(--accent)]" />
        <span dir="auto" className="truncate">{quote.text.replace(/\s+/g, " ")}</span>
      </button>
      <input
        value={quote.note}
        onChange={(e) => onNote(e.target.value)}
        onKeyDown={(e) => {
          if (e.key !== "Enter" && e.key !== "Escape") return;
          e.preventDefault();
          e.stopPropagation();
          onDone();
        }}
        aria-label={`Note about “${quote.text.slice(0, 60)}”`}
        placeholder="Add a note"
        className="h-7 min-w-24 flex-1 bg-transparent px-2 text-[var(--fg)] placeholder-[var(--fg-subtle)] outline-none max-sm:order-last max-sm:basis-full touch:h-10"
      />
      <RemoveButton name="this quote" onClick={onRemove} />
    </div>
  );
}

/** What goes out with the message besides the typed words: quotes, comments on the code, notes on pages, long pastes and files. */
export function DraftChips({
  draftKey,
  draft: { attachments, snippets, quotes, comments, notes },
  change,
  onRemoveFile,
  onExpandSnippet,
  onDone,
}: {
  draftKey: string;
  draft: Draft;
  change: (next: (draft: Draft) => Partial<Draft>) => void;
  onRemoveFile: (id: string) => void;
  onExpandSnippet: (snippet: PastedSnippet) => void;
  /** Writing goes on in the message box. */
  onDone: () => void;
}) {
  const [reading, setReading] = useState(false);
  const [openNote, setOpenNote] = useState<string | null>(null);
  const listed = reading && comments.length > 0;
  const noteAt = notes.findIndex((note) => note.id === openNote);
  return (
    <>
      {quotes.length > 0 && (
        <div className="relative max-h-44 space-y-1.5 overflow-y-auto px-3.5 pt-3 pb-0.5 nb-no-scrollbar">
          {quotes.map((quote) => (
            <QuoteRow
              key={quote.id}
              quote={quote}
              onNote={(note) => change((d) => ({ quotes: d.quotes.map((q) => (q.id === quote.id ? { ...q, note } : q)) }))}
              onRemove={() => {
                change((d) => ({ quotes: d.quotes.filter((q) => q.id !== quote.id) }));
                onDone();
              }}
              onDone={onDone}
            />
          ))}
        </div>
      )}
      {(comments.length > 0 || notes.length > 0 || attachments.length > 0 || snippets.length > 0) && (
        <div className="relative flex max-h-36 flex-wrap items-center gap-2 overflow-y-auto px-3.5 pt-3 pb-0.5 nb-no-scrollbar max-sm:flex-nowrap max-sm:overflow-x-auto">
          {comments.length > 0 && (
            <button
              type="button"
              data-review-comments-chip="true"
              aria-expanded={listed}
              onClick={() => setReading(!listed)}
              className={`${CHIP} pr-2.5 text-left hover:text-[var(--accent)]`}
            >
              <span className={`${TILE} bg-[var(--accent-soft)] text-[var(--accent)]`}>
                <MessageSquare className="h-3.5 w-3.5" />
              </span>
              <span className="font-medium tabular-nums">{comments.length === 1 ? "1 comment" : `${comments.length} comments`}</span>
              <ChevronDown className={`h-3 w-3 text-[var(--fg-subtle)] transition-transform ${listed ? "rotate-180" : ""}`} />
            </button>
          )}
          {notes.map((note, at) => (
            <NoteChip
              key={note.id}
              note={note}
              number={at + 1}
              open={at === noteAt}
              onOpen={() => setOpenNote(at === noteAt ? null : note.id)}
              onRemove={() => removePageNote(draftKey, note.id)}
            />
          ))}
          {snippets.map((snippet) => (
            <div key={snippet.id} data-pasted-snippet-chip="true" className={CHIP}>
              <button
                type="button"
                title="Put this text in the message box"
                onClick={() => onExpandSnippet(snippet)}
                className="flex min-w-0 items-center gap-2 text-left transition-colors hover:text-[var(--accent)]"
              >
                <span className={`${TILE} bg-[var(--accent-soft)] text-[var(--accent)]`}>
                  <FileText className="h-3.5 w-3.5" />
                </span>
                <span className="min-w-0 leading-tight">
                  <span className="block max-w-[180px] truncate font-medium">{snippet.label}</span>
                  <span className="text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                    {snippet.lines === 1
                      ? `${snippet.content.length.toLocaleString()} characters`
                      : `${snippet.lines.toLocaleString()} lines`}
                  </span>
                </span>
              </button>
              <RemoveButton name={snippet.label} onClick={() => change((d) => ({ snippets: d.snippets.filter((s) => s.id !== snippet.id) }))} />
            </div>
          ))}
          {attachments.map((file) => (
            <div key={file.id} data-composer-attachment="true" aria-busy={file.uploading || undefined} className={CHIP}>
              <button
                type="button"
                disabled={!file.path}
                title={file.filename}
                data-file-link={file.path || undefined}
                onClick={() => window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: file.path } }))}
                className="flex min-w-0 items-center gap-2 text-left transition-colors enabled:hover:text-[var(--accent)]"
              >
                <span className="relative">
                  <Thumbnail file={file} />
                  {file.uploading && (
                    <span className="absolute inset-0 flex items-center justify-center rounded-lg bg-[var(--bg)]/60">
                      <Loader2 className="h-3.5 w-3.5 text-[var(--accent)] motion-safe:animate-spin" />
                    </span>
                  )}
                </span>
                <span className="max-w-[180px] truncate font-medium">{file.filename}</span>
              </button>
              <RemoveButton name={file.filename} onClick={() => onRemoveFile(file.id)} />
            </div>
          ))}
        </div>
      )}
      {listed && <CommentList draft={draftKey} comments={comments} />}
      {noteAt >= 0 && <NoteDetails key={openNote} draft={draftKey} note={notes[noteAt]} number={noteAt + 1} onClose={() => setOpenNote(null)} />}
    </>
  );
}
