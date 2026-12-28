import type { TurnMeta } from "./turnFailure";
import type { TimelineItem } from "./types";

/** One thing an agent did with a tool. */
export interface WorkToolStep {
  id: string;
  name: string;
  kind?: string;
  arguments: string;
  output?: string;
  /** There is more to load with `api.messageTools`: the output, and the whole of long arguments. */
  has_output?: boolean;
  is_error?: boolean;
  call_digest?: string;
  status?: "running" | "done" | "error";
  duration_ms?: number | null;
  /** When this window saw the step begin. */
  seen_at?: number;
}

/** Something an agent said between two steps. */
export interface WorkNote {
  /** How many steps came before it. Replies saved before 0.10.0 don't tell. */
  at?: number;
  text: string;
  /** In milliseconds since 1970. */
  time?: number;
  /** It is a message to the reader and not only a note about the next step, so the chat always shows it. */
  report?: boolean;
  /** The agent thought it and did not say it. */
  thought?: boolean;
}

export type StepKind = "command" | "edit" | "read" | "search" | "web" | "browser" | "mcp" | "other";

/** Steps in a row. Of a long turn only the newest are known in full: `older` has a letter for each one before. */
export interface Steps {
  older: string;
  steps: WorkToolStep[];
}

export interface WorkEntry extends Steps {
  note?: WorkNote;
}

/** The work up to a report, or up to the answer. */
export interface WorkSection {
  entries: WorkEntry[];
  report?: WorkNote;
}

/** How many steps of a turn are kept in full, as in work_log.rs. */
const STEPS_IN_FULL = 120;
const LETTERS: Record<string, StepKind> = { c: "command", e: "edit", r: "read", s: "search", w: "web", b: "browser", m: "mcp", o: "other" };
const PATH_ARGS = ["Path", "path", "file_path", "TargetFile", "filename", "AbsolutePath", "notebook_path"];
const COMMAND_ARGS = ["CommandLine", "command", "cmd"];
const QUERY_ARGS = ["query", "Query", "pattern", "url", "Url", "q"];

/** The daemon sorts steps in the same way: `StepKind` in work_log.rs. */
export function classifyTool(tool: WorkToolStep): StepKind {
  const n = `${tool.kind ?? ""} ${tool.name}`.toLowerCase();
  const has = (...words: string[]) => words.some((word) => n.includes(word));
  if (has("subagent", "todo")) return "other";
  // Whose tool it is comes first: one that is called "execute_sql" or "browser_click" runs no command.
  const name = tool.name.toLowerCase();
  const ownName = name.split("__").at(-1)!;
  // The tools for pages and desktops are the same. One that names a page is about that. `preview_` is their older name.
  if (ownName === "computer_open" || (ownName.startsWith("computer_") && argument(tool, ["session_id"]))) return "browser";
  if (/^(?:preview|browser)_/.test(ownName)) return "browser";
  if (/(?:^|_)mcp_|^(?:nb|computer)_/.test(name)) {
    // Most of what they read and write isn't files.
    const onFile = Boolean(argument(tool, PATH_ARGS));
    if (onFile && has("edit", "write", "patch", "replace", "create_file")) return "edit";
    return onFile && has("read", "view") ? "read" : "mcp";
  }
  if (has("command", "bash", "shell", "exec", "terminal", "run_")) return "command";
  if (has("edit", "write", "patch", "replace", "create_file", "apply")) return "edit";
  if (has("search", "grep", "find", "glob", "recall")) return n.includes("web") ? "web" : "search";
  if (has("read", "view", "open_file", "list_dir") || /\bcat\b/.test(n)) return "read";
  if (has("browser", "web", "fetch", "http")) return "web";
  return "other";
}

const PARSED_ARGS_CACHE = new Map<string, Record<string, unknown> | null>();
const MAX_PARSED_ARGS_CACHE = 512;

function parseArgsCached(raw: string): Record<string, unknown> | null | undefined {
  if (!raw) return null;
  if (PARSED_ARGS_CACHE.has(raw)) return PARSED_ARGS_CACHE.get(raw);
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown> | null;
    if (PARSED_ARGS_CACHE.size >= MAX_PARSED_ARGS_CACHE) {
      const oldest = PARSED_ARGS_CACHE.keys().next().value;
      if (oldest !== undefined) PARSED_ARGS_CACHE.delete(oldest);
    }
    PARSED_ARGS_CACHE.set(raw, parsed);
    return parsed;
  } catch {
    return undefined;
  }
}

/** One text value from a tool's arguments. Old versions cut them off, so they may not be valid JSON. */
export function argument(tool: WorkToolStep, names: string[]): string {
  const parsed = parseArgsCached(tool.arguments || "");
  if (parsed === undefined) {
    const field = new RegExp(`"(?:${names.join("|")})"\\s*:\\s*"((?:[^"\\\\]|\\\\.)*)`).exec(tool.arguments);
    if (!field) return "";
    try {
      return JSON.parse(`"${field[1]}"`) as string;
    } catch {
      return field[1];
    }
  }
  for (const name of names) {
    const value = parsed?.[name];
    if (typeof value === "string" && value.trim()) return value;
    if (Array.isArray(value) && value.every((part) => typeof part === "string")) return value.join(" ");
  }
  return "";
}

export const commandOf = (tool: WorkToolStep) => argument(tool, COMMAND_ARGS).trim();

/** What the tool worked on: the command, the file or the words searched for. */
export function toolTarget(tool: WorkToolStep, kind: StepKind): string {
  const order = kind === "search" || kind === "web" ? [QUERY_ARGS, COMMAND_ARGS, PATH_ARGS] : [COMMAND_ARGS, PATH_ARGS, QUERY_ARGS];
  for (const names of order) {
    const value = argument(tool, names).trim();
    if (value) return names === PATH_ARGS ? value.split("/").slice(-2).join("/") : value.split("\n")[0].slice(0, 200);
  }
  return "";
}

export const stepCount = ({ older, steps }: Steps) => older.length + steps.length;
export const failures = ({ older, steps }: Steps) => older.replace(/[^A-Z]/g, "").length + steps.filter((step) => step.is_error).length;

/** Moves the oldest steps of a long turn to their letters, as the daemon does. */
export function countOlder({ older, steps }: Steps): Steps {
  const extra = Math.max(0, steps.length - STEPS_IN_FULL);
  const letters = steps.slice(0, extra).map((step) => {
    const letter = classifyTool(step)[0];
    return step.is_error ? letter.toUpperCase() : letter;
  });
  return { older: older + letters.join(""), steps: extra ? steps.slice(extra) : steps };
}

/** "Ran 4 commands, made 2 edits" */
export function describeSteps({ older, steps }: Steps): string {
  const counts: Record<StepKind, number> = { command: 0, edit: 0, read: 0, search: 0, web: 0, browser: 0, mcp: 0, other: 0 };
  for (const step of steps) counts[classifyTool(step)]++;
  for (const letter of older.toLowerCase()) counts[LETTERS[letter] ?? "other"]++;
  const say = (n: number, verb: string, one: string, many: string) => (n > 0 ? `${verb}${n.toLocaleString()} ${n === 1 ? one : many}` : "");
  const text = [
    say(counts.command, "ran ", "command", "commands"),
    say(counts.edit, "made ", "edit", "edits"),
    say(counts.read, "read ", "file", "files"),
    say(counts.search, "ran ", "search", "searches"),
    say(counts.web, "opened ", "page", "pages"),
    say(counts.browser, "took ", "browser step", "browser steps"),
    say(counts.mcp, "made ", "MCP call", "MCP calls"),
    say(counts.other, "used ", "tool", "tools"),
  ]
    .filter(Boolean)
    .join(", ");
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** A turn's notes with the steps taken after each, up to every report. The last section leads to the answer and can be empty. */
export function workSections(notes: WorkNote[], all: Steps): WorkSection[] {
  const total = stepCount(all);
  const between = (from: number, to: number): Steps => ({
    older: all.older.slice(from, to),
    steps: all.steps.slice(Math.max(0, from - all.older.length), Math.max(0, to - all.older.length)),
  });
  const placed = notes[0]?.at !== undefined;
  const sections: WorkSection[] = [{ entries: [] }];
  const add = (entry: WorkEntry) => {
    if (entry.note || stepCount(entry) > 0) sections[sections.length - 1].entries.push(entry);
  };
  if (placed || notes.length === 0) add(between(0, notes[0]?.at ?? total));
  notes.forEach((note, i) => {
    const did = placed ? between(note.at ?? 0, notes[i + 1]?.at ?? total) : between(total, total);
    if (!note.report) return add({ note, ...did });
    sections[sections.length - 1].report = note;
    sections.push({ entries: [] });
    add(did);
  });
  // Nothing tells which note these steps belong to.
  if (!placed && notes.length > 0 && total > 0) sections[0].entries.push(all);
  return sections;
}

/** Whether what the model thought belongs in the log of this reply, which has one. */
export function foldsThoughts(item?: TimelineItem): boolean {
  return item?.role === "assistant" && /"(?:tools|tool_trace|notes)":\[\{/.test(item.metadata_json);
}

/** The lines NB Code writes when a planned restart or a lost connection stops the work, and when that goes on, also because helpers have ended or a refused turn is tried again. */
export const isPause = (item?: TimelineItem) => item?.role === "epoch_divider" && /"kind":"(?:update|aqua_heal|connection|room)_checkpoint"/.test(item.metadata_json);
export const isWentOn = (item?: TimelineItem) => item?.role === "user" && /"kind":"(?:(?:update|aqua_heal|connection|room|helpers)_resume|try_again)"/.test(item.metadata_json);

/** A reply that was cut in two this way, with the rest of it further down. */
export const isCutInTwo = (items: TimelineItem[], i: number) =>
  items[i].role === "assistant" && /"cause":"(?:app_closed|connection_lost|makes_room)"/.test(items[i].metadata_json) && isWentOn(items[isPause(items[i + 1]) ? i + 2 : i + 1]);

export interface Row {
  item: TimelineItem;
  thoughts?: string;
  /** A reply that a planned restart or a lost connection cut in two. The rest of it follows, so it did not fail. */
  goesOn?: boolean;
}

/**
 * A conversation row by row: the thoughts before a reply with a log go into that, unless they are to be `shown`. A
 * restart or a lost connection after which the work went on is one line.
 */
export function rowsOf(items: TimelineItem[], shown: string | null = null): Row[] {
  return items.flatMap((item, i): Row[] => {
    const before = items[i - 1];
    if (item.role === "reasoning" && item.id !== shown && foldsThoughts(items[i + 1])) return [];
    if (isPause(item) && isWentOn(items[i + 1])) return [];
    // The line that follows says all of it.
    if (item.role === "assistant" && /"cause":"makes_room"/.test(item.metadata_json) && isPause(items[i + 1]) && item.content.startsWith("⚠") && !foldsThoughts(item)) return [];
    const goesOn = isCutInTwo(items, i);
    if (goesOn && item.content.startsWith("⚠") && !foldsThoughts(item)) return [];
    return [{ item, goesOn, thoughts: before?.role === "reasoning" && before.id !== shown && foldsThoughts(item) ? before.content : undefined }];
  });
}

/** What a reply says when its agent only used tools. */
const ONLY_STEPS_RE = /^Completed \d+ (?:steps?|tool calls?)\.$/;

export interface ReplyParts {
  notes: WorkNote[];
  answer: string;
}

/** Splits a saved reply into what the agent said about its work and its answer. */
export function replyParts(text: string, meta: TurnMeta): ReplyParts {
  if (meta.notes) return { notes: meta.notes, answer: ONLY_STEPS_RE.test(text) && meta.tool_calls ? "" : text };
  const separate = separateNarration(text);
  return meta.tool_calls || meta.tools?.length ? sortOldReply(separate) : { notes: [], answer: separate };
}

/** What a reply told the reader: its reports, and then its answer. */
export function told({ notes, answer }: ReplyParts): string {
  return [...notes.filter((note) => note.report).map((note) => note.text), answer].filter(Boolean).join("\n\n");
}

/**
 * Replies saved before 0.8.0 ran separate messages together ("…are fixed.Now the tests").
 * Gives each one its own paragraph again. Only touches a lowercase word or a closing mark,
 * then ". ! ? :", then a capitalised word and a space, and never anything inside code.
 */
function separateNarration(content: string): string {
  let at = 0;
  return content
    .split(/(```[\s\S]*?(?:```|$)|`[^`\n]*`)/)
    .map((part, i) => {
      const start = at;
      at += part.length;
      if (i % 2) return part;
      const split = (match: string, before: string, bold: string | undefined, offset: number) => {
        // "wait.**The daily report**" starts bold there; "**All done.**The next" ends it.
        const end = start + offset + before.length;
        const marks = bold ? content.slice(content.lastIndexOf("\n\n", end) + 1, end).split("**").length - 1 : 0;
        return marks % 2 ? match : `${before}\n\n${bold ?? ""}`;
      };
      const joined = part.replace(/((?:^|[\s("'*])[a-z][a-z'’-]+["')*]*[.!?:])(\*\*)?(?=[A-Z][a-z'’]*(?:[ ,]|: ))/g, split);
      return start > 0 ? joined.replace(/^([.!?:])(\*\*)?(?=[A-Z][a-z'’]*(?:[ ,]|: ))/, split) : joined;
    })
    .join("");
}

function paragraphs(text: string): string[] {
  const found: string[] = [];
  let open: string[] = [];
  let fence = false;
  for (const line of text.split("\n")) {
    if (/^\s*(?:```|~~~)/.test(line)) fence = !fence;
    if (line.trim() || fence) open.push(line);
    else if (open.length > 0) found.push(open.splice(0).join("\n"));
  }
  return open.length > 0 ? [...found, open.join("\n")] : found;
}

const BLOCK_RE = /^\s*(?:#{1,6} |[-*+•] |\d+[.)] |\||```|~~~|>|!\[|---)/m;
/** Words that agents use for what they are doing or about to do. */
const DOING_RE =
  /(?:^|[.:;!?,] |\b(?:then|and|so|now|next|first|before that|meanwhile,?) )(?:I'm (?:now |also |just |still )?\w+ing\b|I'll\b|I will\b|I need to\b|let me\b|let's\b)|(?:^|[.:;!?] )(?:(?:Now|Next|First|Then|Last(?:ly)?|Finally|Meanwhile|Also)\b[ ,:]|(?:One|Two) (?:last|more)\b|Last (?:step|check|job|thing|look|pass|piece)s?\b|[A-Z][a-z]+ing\b(?! (?:is|was|are|has|now)\b)|On it\b)/i;

/** How much a paragraph reads like a note about the work, and below zero like something the reader should see. */
function noteLikeness(paragraph: string): number {
  if (paragraph.includes("\n") || BLOCK_RE.test(paragraph) || paragraph.startsWith("**")) return -2;
  if (paragraph.length > 400) return -1.5;
  return DOING_RE.test(paragraph) ? 1 : -0.25;
}

/** What it costs to change between notes and the rest, so that one odd paragraph doesn't split a run. */
const CHANGE = 1.5;

/**
 * Before 0.10.0 a reply was saved with all that its agent had said on the way in one text, hundreds of paragraphs in a
 * long turn. This finds the runs of notes in it by how they read. In 106 replies whose answers are known from the
 * agent's own records it folds 93% of the notes, and 3 of the 681 paragraphs of the answers.
 */
function sortOldReply(text: string): ReplyParts {
  const parts = paragraphs(text);
  // The best way to sort everything up to here, when this paragraph is a note and when it isn't.
  let asNote = { score: 0, folded: [] as boolean[] };
  let shown = { score: 0, folded: [] as boolean[] };
  for (const part of parts) {
    const likeness = noteLikeness(part);
    const next = (same: typeof shown, other: typeof shown, gain: number, folds: boolean) => {
      const changes = other.score - CHANGE > same.score;
      const { score, folded } = changes ? other : same;
      return { score: score - (changes ? CHANGE : 0) + gain, folded: [...folded, folds] };
    };
    [asNote, shown] = [next(asNote, shown, likeness, true), next(shown, asNote, -likeness, false)];
  }
  const { folded } = asNote.score - CHANGE > shown.score ? asNote : shown;
  // A turn ends with its answer.
  folded[folded.length - 1] = false;
  // A few sentences are quicker to read than to open.
  if (folded.filter(Boolean).length < 3) return { notes: [], answer: text };
  const notes: WorkNote[] = [];
  let answer: string[] = [];
  parts.forEach((part, i) => {
    if (!folded[i]) return answer.push(part);
    if (answer.length > 0) notes.push({ text: answer.join("\n\n"), report: true });
    answer = [];
    notes.push({ text: part });
  });
  return { notes, answer: answer.join("\n\n") };
}
