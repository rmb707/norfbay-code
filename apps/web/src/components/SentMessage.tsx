import { Bot, Cpu, FileText, Folder, MessageSquare } from "lucide-react";
import { useMemo, type ReactNode } from "react";
import { notePlace, noteTitle } from "../browser/pageNotes";
import type { Mention } from "../composer/drafts";
import { crewIdIn, linkCalls, useCrew } from "../crew/crew";
import { bySender, FOLDER, mentionPattern, sourceLabel, takeShown, toDraft } from "../composer/message";
import { keyed } from "../key";
import { showQuote } from "../composer/quotes";
import { useMediaDragOut } from "../files/dragOut";
import { linesLabel } from "../review/comments";
import { MODEL_EXT_RE } from "./InlineModel";
import { AnswerDraft, MarkdownView, MediaFigure, openLocalPreview } from "./MarkdownView";

const FOLD_LINES = 12;
const FOLD_CHARS = 1200;

function MentionLink({ mention }: { mention: Mention }) {
  const agent = crewIdIn(mention.href);
  const thread = /^nb-thread:\/\/(.+)$/.exec(mention.href)?.[1];
  const className = "inline-flex max-w-full items-center gap-1 rounded-md bg-[var(--accent-soft)] px-1.5 align-baseline text-[0.93em] font-medium text-[var(--accent)]";
  if (!thread) {
    const Icon = agent ? Bot : Cpu;
    return (
      <span data-agent-mention={agent} className={className}>
        <Icon aria-hidden className="size-3 shrink-0" />
        <span className="truncate">{mention.label}</span>
      </span>
    );
  }
  return (
    <button
      type="button"
      data-agent-link={thread}
      title="Open this thread"
      onClick={() => window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: thread } }))}
      className={`nb-inline-target relative ${className} transition hover:brightness-110 touch:after:absolute touch:after:-inset-2.5`}
    >
      <MessageSquare aria-hidden className="size-3 shrink-0" />
      <span className="truncate">{mention.label}</span>
    </button>
  );
}

function withMentions(text: string, mentions: Mention[]): ReactNode {
  const pattern = mentionPattern(mentions);
  if (!pattern) return text;
  return text.split(pattern).map((part, i) => {
    const mention = i % 2 ? mentions.find((m) => m.label === part) : undefined;
    return mention ? <MentionLink key={i} mention={mention} /> : part;
  });
}

/** Says that an agent wrote what follows, with the way to its thread. */
function Sender({ name, mentions }: { name: string | null; mentions: Mention[] }) {
  return (
    <p data-sent-by={name ?? "you"} className="mb-1 flex min-w-0 items-center gap-1.5 text-[12px] leading-snug text-[var(--fg-muted)]">
      {name ? <Bot aria-hidden className="size-3.5 shrink-0" /> : null}
      <span className="min-w-0 truncate">{name ? <>From {withMentions(name, mentions)}</> : "You"}</span>
    </p>
  );
}

/** A remark that went out with the message, and the way to what it is about. */
function Remark({ number, text, about, title, picture, onOpen }: { number: number; text: string; about: string; title: string; picture?: string; onOpen?: () => void }) {
  return (
    <button
      type="button"
      data-sent-remark={number}
      title={title}
      disabled={!onOpen}
      onClick={onOpen}
      className="flex w-full items-center gap-2.5 rounded-xl bg-[var(--glass-pill)] p-1.5 pr-3 text-left transition enabled:hover:bg-[var(--glass-pill-hover)] touch:min-h-11"
    >
      {picture ? (
        <img src={keyed(picture)} alt="" loading="lazy" className="h-11 w-16 shrink-0 rounded-lg object-cover" />
      ) : (
        <span className="ml-1 w-4 shrink-0 text-center text-[11px] tabular-nums text-[var(--fg-subtle)]">{number}</span>
      )}
      <span className="min-w-0 flex-1 leading-snug">
        <span dir="auto" className="block whitespace-pre-line [overflow-wrap:anywhere]">{text}</span>
        <span className="block truncate text-[11.5px] text-[var(--fg-muted)]">{about}</span>
      </span>
    </button>
  );
}

/** A non-image file pill that was sent with the message; regular files can also be dragged straight out. */
function SentAttachmentPill({ file }: { file: { path: string; filename: string; mime_type: string } }) {
  const isFolder = file.mime_type === FOLDER;
  const dragOut = useMediaDragOut({ path: file.path, enabled: !isFolder });
  return (
    <button
      type="button"
      data-user-attachment="true"
      data-file-link={file.path}
      data-drag-file={isFolder ? undefined : file.path}
      data-dragging={dragOut.dragging ? "true" : undefined}
      {...(isFolder ? {} : dragOut.dragProps)}
      title={isFolder ? file.path : `${file.path} — drag into another app or click to open`}
      onClick={() => {
        if (!dragOut.wasDragged()) openLocalPreview({ path: file.path });
      }}
      className={`inline-flex max-w-full items-center gap-1.5 rounded-lg bg-[var(--glass-pill)] px-2 py-1 text-[12px] text-[var(--fg-muted)] transition hover:bg-[var(--glass-pill-hover)] hover:text-[var(--fg)] touch:min-h-11 ${
        isFolder ? "" : "cursor-grab active:cursor-grabbing"
      }`}
    >
      {isFolder ? <Folder className="h-3.5 w-3.5 shrink-0" /> : <FileText className="h-3.5 w-3.5 shrink-0" />}
      <span className="truncate">{file.filename}</span>
    </button>
  );
}

/** What a person sent: passages they quoted, their words, remarks on code and pages, and the files that went along. One that
 *  `calls` agents shows them alike, however they were typed. */
export function SentMessage({ content, calls = false, open, onToggle, whole }: { content: string; calls?: boolean; open: boolean; onToggle: () => void; whole?: boolean }) {
  const crew = useCrew();
  const { text, quotes, mentions, attachments, comments, notes, shown: marks } = useMemo(() => {
    const [rest, shown] = takeShown(calls ? linkCalls(content, true) : content);
    return { ...toDraft(rest), shown };
  }, [content, calls, crew]);
  // The window with the line on it, then what is inside the line.
  const picturesOf = (name: string) => attachments.filter((file) => file.filename === name || file.filename === `${name}, close up`);
  const isMarkPicture = (file: (typeof attachments)[number]) => marks.some((mark) => picturesOf(mark.name).includes(file));
  const previews = attachments.filter((file) => (file.is_image && !isMarkPicture(file)) || (file.mime_type !== FOLDER && MODEL_EXT_RE.test(file.path)));
  const files = attachments.filter((file) => !file.is_image && !previews.includes(file));
  // What people type is shown as typed, except code and pictures, which are unreadable that way.
  const isMarkdown = /^\s*(?:```|~~~)|!\[[^\]]*\]\([^)]+\)/m.test(text);
  const lines = text.split("\n");
  const isLong = !isMarkdown && (lines.length > FOLD_LINES || text.length > FOLD_CHARS);
  const shown = isLong && !open ? `${lines.slice(0, 10).join("\n").slice(0, 900)}…` : text;
  const parts = bySender(shown);
  const hasSenders = parts.some((part) => part.from !== null);

  return (
    <div className="space-y-2">
      {quotes.map((it) => (
        <div key={it.id}>
          <button
            type="button"
            data-sent-quote={it.messageId}
            title="Show where this is from"
            onClick={() => showQuote(it)}
            className="block w-full rounded-r-lg border-l-2 border-[var(--accent)]/50 py-0.5 pr-2 pl-3 text-left text-[13px] leading-[1.5] text-[var(--fg-muted)] transition-colors hover:border-[var(--accent)] hover:text-[var(--fg)]"
          >
            <span dir="auto" className="line-clamp-3 whitespace-pre-line [overflow-wrap:anywhere]">{it.text}</span>
          </button>
          {it.note && <p dir="auto" className="mt-1 [overflow-wrap:anywhere]">{it.note}</p>}
        </div>
      ))}
      {text && (
        <div data-message-text="true" dir="auto" className="whitespace-pre-wrap [overflow-wrap:anywhere]">
          {hasSenders
            ? parts.map((part, i) => (
                <div key={i} className={i > 0 ? "mt-3" : undefined}>
                  <Sender name={part.from} mentions={mentions} />
                  {part.from !== null || isMarkdown ? <AnswerDraft.Provider value={null}><MarkdownView content={part.text} whole={whole} /></AnswerDraft.Provider> : withMentions(part.text, mentions)}
                </div>
              ))
            : isMarkdown ? <AnswerDraft.Provider value={null}><MarkdownView content={text} whole={whole} /></AnswerDraft.Provider> : withMentions(shown, mentions)}
        </div>
      )}
      {(comments.length > 0 || notes.length > 0 || marks.length > 0) && (
        <div className="space-y-1.5">
          {marks.map(({ name, about }, i) => {
            const [whole, inside = whole] = picturesOf(name);
            const words = about["Under the line"] ?? about.Window ?? about.App ?? name;
            return (
              <Remark
                key={name}
                number={i + 1}
                text={words}
                about={[about.App, about.Window, about.Address].filter((part) => part && part !== words).join(", ")}
                title={about.Address ?? words}
                picture={inside?.preview_url}
                onOpen={whole && (() => openLocalPreview({ path: whole.path! }))}
              />
            );
          })}
          {comments.map((comment, i) => (
            <Remark
              key={comment.id}
              number={i + 1}
              text={comment.text}
              about={`${comment.path}, ${linesLabel(comment)}${comment.side === "old" ? " before the change" : ""}`}
              title={comment.quote || comment.path}
              onOpen={() => window.dispatchEvent(new CustomEvent("nb-open-file", { detail: { path: comment.path, lineStart: comment.from, lineEnd: comment.to } }))}
            />
          ))}
          {notes.map((note, i) => (
            <Remark
              key={note.id}
              number={i + 1}
              text={note.note}
              about={`${noteTitle(note)} on ${notePlace(note)}${note.origin?.file ? `, ${sourceLabel(note.origin)}` : ""}`}
              title={note.selector}
              picture={note.picture?.preview_url}
              onOpen={note.picture && (() => openLocalPreview({ path: note.picture!.path }))}
            />
          ))}
        </div>
      )}
      {previews.map((file) => <MediaFigure key={file.path} alt={file.filename} src={file.path} />)}
      {files.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {files.map((file) => (
            <SentAttachmentPill key={file.path} file={file} />
          ))}
        </div>
      )}
      {isLong && (
        <button
          type="button"
          data-user-fold-toggle="true"
          aria-expanded={open}
          onClick={onToggle}
          className="inline-flex select-none items-center gap-1 rounded-md px-1.5 py-0.5 tabular-nums text-[11px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] touch:min-h-11"
        >
          {open ? "Show less" : lines.length > FOLD_LINES ? `Show all ${lines.length} lines` : "Show all"}
        </button>
      )}
    </div>
  );
}
