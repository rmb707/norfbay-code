/** What typing does by itself in a message: lists and code blocks go on, and brackets go around a selection. */

/** Replaces `start` to `end` with `text`, then selects from `select` to `selectEnd`. */
export interface Edit {
  start: number;
  end: number;
  text: string;
  select: number;
  selectEnd?: number;
}

const ITEM = /^(\s*(?:>\s?)*)(?:(\d{1,9})([.)])|([-*+•]))(\s+)(\[[ xX]\]\s+)?/;
const QUOTED = /^(\s*(?:>\s?)+)/;
const FENCE = /^(\s*)(`{3,}|~{3,})([^`]*)$/;
const PAIRS: Record<string, string> = { "(": ")", "[": "]", "{": "}", '"': '"', "'": "'", "`": "`", "*": "*", _: "_", "~": "~" };

const lineStart = (text: string, at: number) => text.lastIndexOf("\n", at - 1) + 1;
const lineEnd = (text: string, at: number) => (text.indexOf("\n", at) + 1 || text.length + 1) - 1;
const insert = (start: number, end: number, text: string): Edit => ({ start, end, text, select: start + text.length });

/** The fence of the code block that `at` stands in. */
function openFence(text: string, at: number): { mark: string; indent: string } | null {
  let open: { mark: string; indent: string } | null = null;
  for (const line of text.slice(0, lineStart(text, at)).split("\n")) {
    const [, indent, mark, info] = FENCE.exec(line) ?? [];
    if (!mark) continue;
    if (!open) open = { mark, indent };
    else if (mark[0] === open.mark[0] && mark.length >= open.mark.length && !info.trim()) open = null;
  }
  return open;
}

/** What a new line does here, or null for a plain one. */
export function newLine(text: string, start: number, end: number): Edit | null {
  const from = lineStart(text, start);
  const line = text.slice(from, start);
  const whole = text.slice(from, lineEnd(text, start));

  const block = openFence(text, start);
  if (block) {
    const isEnd = FENCE.exec(whole)?.[2].startsWith(block.mark);
    if (isEnd) return null;
    // A second empty line at the end leaves the block.
    const rest = text.slice(end).trim();
    if (!whole.trim() && start === end && text.slice(0, from).endsWith("\n\n") && (!rest || rest === block.mark)) {
      return insert(from - 1, text.length, `${block.indent}${block.mark}\n`);
    }
    return insert(start, end, `\n${/^\s*/.exec(line)![0]}`);
  }
  const [, indent, mark] = FENCE.exec(line) ?? [];
  if (mark && start === end && whole === line) {
    // Opening one closes it as well, unless its end is already there.
    const closed = text.slice(end).split("\n").some((l) => l.trim() === mark);
    return { start, end, text: closed ? `\n${indent}` : `\n${indent}\n${indent}${mark}`, select: start + 1 + indent.length };
  }

  const item = ITEM.exec(line);
  const quote = item ? null : QUOTED.exec(line);
  const lead = item?.[0] ?? quote?.[0];
  if (lead === undefined) return null;
  if (!whole.slice(lead.length).trim()) {
    // An empty item ends the list, or goes out one level first.
    const inner = /^\s{2}/.test(line);
    return { start: from, end: inner ? from + 2 : Math.max(end, from + whole.length), text: "", select: inner ? start - 2 : from };
  }
  if (!item) return insert(start, end, `\n${lead}`);
  const [, before, number, dot, bullet, space, box] = item;
  return insert(start, end, `\n${before}${number ? `${Number(number) + 1}${dot}` : bullet}${space}${box ? "[ ] " : ""}`);
}

/** Moves the chosen list items or lines of code in or out. Null where Tab means something else. */
export function indent(text: string, start: number, end: number, out: boolean): Edit | null {
  const from = lineStart(text, start);
  const to = lineEnd(text, Math.max(start, end - (text[end - 1] === "\n" ? 1 : 0)));
  const lines = text.slice(from, to).split("\n");
  if (!openFence(text, start) && !ITEM.test(lines[0])) return null;
  const moved = lines.map((line) => (out ? line.replace(/^(?:\t| {1,2})/, "") : line && `  ${line}`));
  const first = moved[0].length - lines[0].length;
  const all = moved.join("\n").length - lines.join("\n").length;
  if (all === 0) return out ? { start, end: start, text: "", select: start, selectEnd: end } : null;
  return { start: from, end: to, text: moved.join("\n"), select: Math.max(from, start + first), selectEnd: Math.max(from, end + all) };
}

/** A bracket, quote or mark typed over a selection goes around it. */
export function surround(text: string, start: number, end: number, key: string): Edit | null {
  const close = PAIRS[key];
  if (!close || start === end || !text.slice(start, end).trim()) return null;
  return { start, end, text: `${key}${text.slice(start, end)}${close}`, select: start + 1, selectEnd: end + 1 };
}

/** What a key does to the text besides being typed, or null. Enter is only asked about where it makes a new line. */
export function editForKey(e: React.KeyboardEvent, text: string, start: number, end: number): Edit | null {
  // Option or AltGr is how some keyboards type a bracket.
  if (e.metaKey || (e.ctrlKey && !e.altKey)) return null;
  if (e.key === "Tab") return e.altKey ? null : indent(text, start, end, e.shiftKey);
  if (e.key === "Enter") return newLine(text, start, end);
  return surround(text, start, end, e.key);
}

/** Does the edit as if it was typed, so that undo takes it back like any other. */
export function applyEdit(el: HTMLTextAreaElement, { start, end, text, select, selectEnd = select }: Edit): void {
  el.focus({ preventScroll: true });
  el.setSelectionRange(start, end);
  if (start !== end || text) {
    const done = text ? document.execCommand("insertText", false, text) : document.execCommand("delete");
    if (!done) {
      el.setRangeText(text, start, end);
      el.dispatchEvent(new InputEvent("input", { bubbles: true }));
    }
  }
  el.setSelectionRange(select, selectEnd);
}
