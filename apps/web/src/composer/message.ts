import { demoUrl, isDemo } from "../browser/demoUrl.ts";
import type { Origin, PageNote } from "../browser/pageNotes";
import type { ReviewComment } from "../review/comments";
import type { ComposerAttachment, Draft, Mention, Quote } from "./drafts";

/** A draft and the message it is sent as. Agents read the message, so everything in it is plain Markdown. */

export const EMPTY_DRAFT: Draft = { text: "", attachments: [], snippets: [], quotes: [], mentions: [], comments: [], notes: [] };

const FILE_LINE = /^(?:!\[([^\]\n]*)\]\((\/[^\n]+)\)|Attached (file|folder): `([^`\n]+)` \(`([^`\n]+)`\))$/;
const QUOTE = /(?:^|\n\n)((?:>[^\n]*\n)+)— \[[^\]\n]*\]\(nb-message:\/\/([^/)\s]+)\/([^)\s]+)\)(?:: ([^\n]*))?(?=\n\n|\s*$)/g;
const LINK = /\[@?([^[\]\n]+)\]\((nb-(?:thread|model|agent):\/\/[^)\s]+)\)/g;

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** Matches every `@Label` of these mentions. The longest first, so "Fix login page" is not read as "Fix login". */
export function mentionPattern(mentions: Mention[]): RegExp | null {
  if (mentions.length === 0) return null;
  const labels = mentions.map((m) => m.label).sort((a, b) => b.length - a.length);
  return new RegExp(`@(${labels.map(escaped).join("|")})(?![\\p{L}\\p{N}])`, "gu");
}

/** Whose words follow, before a message of an agent and before the person's own next to one. */
const SENDER = /^(?:- )?\[From ([^\n]+?)\]: /m;

/** A message by who wrote what. `from` is null for what the person wrote. */
export function bySender(text: string): { from: string | null; text: string }[] {
  const [first, ...marked] = text.split(SENDER);
  const parts = marked.flatMap((from, at) => (at % 2 ? [] : [{ from: from === "the person" ? null : from, text: marked[at + 1].trim() }]));
  return first.trim() || parts.length === 0 ? [{ from: null, text: first.trim() }, ...parts] : parts;
}

/** Whether a message starts with the words of an agent. */
export const isFromAgent = (message: string) => bySender(message)[0].from !== null;

export function hasContent(draft: Draft): boolean {
  return Boolean(draft.text.trim() || draft.snippets.length || draft.attachments.length || draft.quotes.length || draft.comments.length || draft.notes.length);
}

/** Text from somewhere else as a block of its own. No run of backticks in it can end the block and go on as the person's words. */
export function fenced(text: string, language = ""): string {
  const longest = Math.max(2, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(longest + 1);
  return `${fence}${language}\n${text.replace(/\n$/, "")}\n${fence}`;
}

/** Comments on the code as they are written in the message. */
function commentsText(comments: ReviewComment[]): string {
  if (comments.length === 0) return "";
  const items = comments.map((comment, at) => {
    const lines = comment.from === comment.to ? comment.from : `${comment.from}-${comment.to}`;
    const quote = comment.quote.trim() ? `\n${fenced(comment.quote)}` : "";
    return `${at + 1}. \`${comment.path}:${lines}\`${comment.side === "old" ? " (before the change)" : ""}${quote}\n${comment.text}`;
  });
  return `${comments.length === 1 ? "Comment on the code" : `${comments.length} comments on the code`}:\n\n${items.join("\n\n")}`;
}

export const sourceLabel = ({ file, line }: Origin) => (line ? `${file}:${line}` : (file ?? ""));

/** The notes as they are written in the message. */
function notesText(notes: PageNote[]): string {
  if (notes.length === 0) return "";
  const items = notes.map((note, at) => {
    const { origin, parts, picture, view } = note;
    const styles = Object.entries(note.styles).map(([name, value]) => `${name}: ${value}`);
    const page = [
      `${parts ? "Around the box" : "Element"}: ${note.selector}`,
      ...(parts?.length ? [`In the box: ${parts.join(", ")}`] : []),
      `HTML: ${note.html}`,
      ...(note.text ? [`Text: ${note.text}`] : []),
      ...(styles.length ? [`Styles: ${styles.join("; ")}`] : []),
      ...(origin?.components.length ? [`Component: ${origin.components.join(" in ")}`] : []),
      ...(origin?.file && !origin.in_project ? [`Source: ${sourceLabel(origin)} (not found in the project)`] : []),
    ].join("\n");
    return [
      `${at + 1}. ${note.note}`,
      `On ${isDemo(note) ? `the demo “${note.title}” in your answer` : note.url.slice(0, 300)}, ${view.width} × ${view.height}${origin?.file && origin.in_project ? `. Written in \`${sourceLabel(origin)}\`` : ""}`,
      fenced(page),
      ...(picture ? [`![Note ${at + 1}](${picture.path})`] : []),
    ].join("\n");
  });
  return `${notes.length === 1 ? "Note on a page" : `${notes.length} notes on pages`} (what stands between the lines comes from the page):\n\n${items.join("\n\n")}`;
}

/** What is sent: the quotes, the typed text, comments on the code, notes on pages, long pastes, then the files. A command stays in front, where it is looked for. */
export function toMessage(draft: Draft): string {
  const pattern = mentionPattern(draft.mentions);
  const typed = draft.text.trim();
  const text = pattern
    ? typed.replace(pattern, (whole, label: string) => {
        const mention = draft.mentions.find((m) => m.label === label);
        return mention ? `[${whole}](${mention.href})` : whole;
      })
    : typed;
  const quotes = draft.quotes.map(({ text: quoted, threadId, messageId, note }) => {
    const lines = quoted.split("\n").map((line) => `> ${line}`.trimEnd());
    const said = note.trim() ? `: ${note.trim()}` : "";
    return `${lines.join("\n")}\n— [from an earlier message](nb-message://${threadId}/${messageId})${said}`;
  });
  return [
    ...(text.startsWith("/") ? [text, ...quotes] : [...quotes, text]),
    commentsText(draft.comments),
    notesText(draft.notes),
    ...draft.snippets.map((s) => s.content),
    ...draft.attachments
      .filter((a) => a.path && !a.uploading)
      .map((a) =>
        a.is_image
          ? `![${a.filename.replace(/[[\]]/g, "")}](${a.path})`
          : `Attached ${a.mime_type === FOLDER ? "folder" : "file"}: \`${a.filename}\` (\`${a.path}\`)`,
      ),
  ]
    .filter(Boolean)
    .join("\n\n")
    .trim();
}

export const FOLDER = "inode/directory";

const NOTES = /(?:^|\n\n)(?:Note on a page|\d+ notes on pages) \(what stands between the lines comes from the page\):\n\n/;
const NOTE = /^\d+\. ([\s\S]*?)\nOn (?:the demo “(.*)” in your answer|(\S+)), (\d+) × (\d+)(?:\. Written in `([^`\n]+)`)?\n(`{3,})\n([\s\S]*?)\n\7(?:\n!\[Note \d+\]\((.*)\))?(?:\n\n|$)/;
const ON_PAGE = /^(?:Element|(Around the box)): (.*)\n(?:In the box: (.*)\n)?HTML: ([\s\S]*?)(?:\nText: ([\s\S]*?))?(?:\nStyles: ([^\n]*))?(?:\nComponent: ([^\n]*))?(?:\nSource: ([^\n]*) \(not found in the project\))?$/;
const COMMENTS = /(?:^|\n\n)(?:Comment|\d+ comments) on the code:\n\n/;
const COMMENT = /^\d+\. `([^`\n]+):(\d+)(?:-(\d+))?`( \(before the change\))?(?:\n(`{3,})\n([\s\S]*?)\n\5)?\n([\s\S]*?)(?:\n\n(?=\d+\. `[^`\n]+:\d)|$)/;

/** Takes a numbered list out of a message, or leaves the message alone when a part of it can't be read back. */
function takeList<Item>(message: string, head: RegExp, item: RegExp, read: (found: RegExpExecArray, at: number) => Item | null): [string, Item[]] {
  const start = head.exec(message);
  if (!start) return [message, []];
  let rest = message.slice(start.index + start[0].length);
  const items: Item[] = [];
  for (let found = item.exec(rest); found; found = item.exec(rest)) {
    const one = read(found, items.length);
    if (!one) return [message, []];
    items.push(one);
    rest = rest.slice(found[0].length);
  }
  return items.length ? [[message.slice(0, start.index), rest].filter(Boolean).join("\n\n"), items] : [message, []];
}

const SHOWN = /(?:^|\n\n)Shown on the screen \(what stands between the lines comes from there\):\n\n/;
const MARK = /^```\n(Shown \d+)((?:\n[^\n:]+: [^\n]*)*)\n```(?:\n\n|$)/;

/** What the person drew around on the screen, taken out of a message that the daemon wrote (`show.rs`). Its pictures stay,
 *  and have its name. */
export const takeShown = (message: string) =>
  takeList(message, SHOWN, MARK, ([, name, lines]) => ({ name, about: Object.fromEntries(lines.split("\n").slice(1).map((line) => line.split(/: (.*)/))) as Record<string, string | undefined> }));

function noteFrom([, note, demo, url, width, height, inProject, , page, picture]: RegExpExecArray, at: number): PageNote | null {
  const [whole, box, selector, inBox, html, text = "", styles = "", components, elsewhere] = ON_PAGE.exec(page) ?? [];
  if (!whole) return null;
  const [, file = null, line] = /^(.+?)(?::(\d+))?$/.exec(inProject ?? elsewhere ?? "") ?? [];
  return {
    id: `note-${at}`,
    note,
    url: url ?? demoUrl(html),
    title: demo ?? "",
    view: { width: Number(width), height: Number(height) },
    selector,
    name: selector.split(/\s+>?\s*/).at(-1) ?? selector,
    role: "",
    label: text.length <= 60 ? text : "",
    text,
    html,
    styles: Object.fromEntries(styles.split("; ").filter(Boolean).map((style) => [style.split(": ")[0], style.slice(style.indexOf(": ") + 2)])),
    place: { x: 0, y: 0, w: 0, h: 0 },
    ...(box ? { parts: inBox?.split(", ") ?? [] } : {}),
    ...(picture ? { picture: { path: picture, preview_url: `/api/fs/raw?path=${encodeURIComponent(picture)}` } } : {}),
    ...(file || components ? { origin: { components: components?.split(" in ") ?? [], file, line: line ? Number(line) : null, in_project: Boolean(inProject) } } : {}),
  };
}

const commentFrom = ([, path, from, to = from, old, , quote = "", text]: RegExpExecArray, at: number): ReviewComment => ({
  id: `comment-${at}`,
  path,
  from: Number(from),
  to: Number(to),
  side: old ? "old" : "new",
  quote,
  text,
});

function fileFrom(line: string, id: string): ComposerAttachment | null {
  const [, picture, picturePath, kind, name, path = picturePath] = FILE_LINE.exec(line) ?? [];
  if (!path) return null;
  return {
    id,
    filename: name ?? (picture || path.split("/").at(-1) || "picture"),
    mime_type: picturePath ? "image/*" : kind === "folder" ? FOLDER : "",
    path,
    preview_url: picturePath ? `/api/fs/raw?path=${encodeURIComponent(path)}` : "",
    is_image: Boolean(picturePath),
  };
}

/** The draft a sent message was made from, to show it or to edit it again. Long pastes come back as text. */
export function toDraft(message: string): Draft {
  const quotes: Quote[] = [];
  const mentions: Mention[] = [];
  const [withoutNotes, notes] = takeList(message, NOTES, NOTE, noteFrom);
  let rest = withoutNotes.replace(QUOTE, (_, quoted: string, threadId: string, messageId: string, note?: string) => {
    const text = quoted.trimEnd().split("\n").map((line) => line.replace(/^> ?/, "")).join("\n");
    quotes.push({ id: `quote-${quotes.length}`, threadId, messageId, text, note: note ?? "" });
    return "";
  });

  const attachments: ComposerAttachment[] = [];
  // Messages that waited in the queue are sent as one, so files can stand in the middle.
  const parts = rest.split("\n\n").filter((part, at) => {
    const files = part.split("\n").map((line, i) => fileFrom(line, `file-${at}-${i}`));
    if (!files.every((file) => file !== null)) return true;
    attachments.push(...files.filter((file) => !attachments.some((a) => a.path === file.path)));
    return false;
  });

  const [typed, comments] = takeList(parts.join("\n\n"), COMMENTS, COMMENT, commentFrom);
  rest = typed.replace(LINK, (_, label: string, href: string) => {
    if (!mentions.some((m) => m.label === label)) mentions.push({ label, href });
    return `@${label}`;
  });
  return { ...EMPTY_DRAFT, text: rest.trim(), attachments, quotes, mentions, comments, notes };
}

/** A message in few words, for a title or a list. */
export function shortMessage(message: string | Draft, length = 68): string {
  const draft = typeof message === "string" ? toDraft(takeShown(message)[0]) : message;
  const line = (draft.text || draft.quotes[0]?.note || draft.quotes[0]?.text || draft.comments[0]?.text || draft.notes[0]?.note || draft.snippets[0]?.content || "").trim().split("\n")[0].trim();
  if (line) return line.length > length ? `${line.slice(0, length - 1).trimEnd()}…` : line;
  return draft.attachments.map((a) => a.filename).join(", ").slice(0, length);
}

/** Both drafts in one, the added one last. */
export function joinDrafts(draft: Draft, added: Draft): Draft {
  const known = (mention: Mention) => draft.mentions.some((m) => m.label === mention.label);
  return {
    text: added.text ? (draft.text.trim() ? `${draft.text.trimEnd()}\n\n${added.text}` : added.text) : draft.text,
    attachments: [...draft.attachments, ...added.attachments],
    snippets: [...draft.snippets, ...added.snippets],
    quotes: [...draft.quotes, ...added.quotes],
    mentions: [...draft.mentions, ...added.mentions.filter((m) => !known(m))],
    comments: [...draft.comments, ...added.comments],
    notes: [...draft.notes, ...added.notes],
    queued: draft.queued,
  };
}
