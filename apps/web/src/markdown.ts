// Reads the Markdown models write (CommonMark, plus GitHub's tables, tasks, footnotes and alerts) into plain data.
// It runs on every update of a streaming reply, so it stays linear, and text it doesn't understand is kept as written.
// Where models and the standard disagree it follows the models; each such place says so.

export type Inline =
  | { kind: "text" | "code"; text: string }
  | { kind: "break" }
  | { kind: "strong" | "em" | "del" | "kbd" | "sub" | "sup" | "mark" | "u"; children: Inline[] }
  /** An empty `href` means the address is still streaming in. */
  | { kind: "link"; href: string; children: Inline[] }
  | { kind: "image"; src: string; alt: string }
  | { kind: "note"; id: string };

export type Align = "left" | "center" | "right" | undefined;

export interface ListItem {
  /** Whether a task is done. Null for an ordinary item. */
  task: boolean | null;
  blocks: Block[];
}

export type Block =
  | { kind: "paragraph" | "math"; text: string }
  | { kind: "heading"; level: number; text: string }
  | { kind: "code"; lang: string; text: string }
  | { kind: "rule" }
  /** `start` is null for bullets. */
  | { kind: "list"; start: number | null; loose: boolean; items: ListItem[] }
  | { kind: "quote"; alert: string | null; blocks: Block[] }
  | { kind: "table"; align: Align[]; header: string[]; rows: string[][] }
  | { kind: "details"; summary: string; blocks: Block[] };

export interface Definitions {
  links: Map<string, string>;
  notes: Map<string, string>;
}

export interface MarkdownDocument extends Definitions {
  /** Each block with the text it came from, so a caller can skip the ones that did not change. */
  blocks: { block: Block; source: string }[];
}

const FENCE = /^\s*(`{3,}|~{3,})(.*)$/;
const HEADING = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/;
const RULE = /^ {0,3}(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const MARKER = /^[ \t]*([-*+]|\d{1,9}[.)])(?=[ \t]|$)/;
/** What may start a list right under a paragraph: "2019. A year" on a wrapped line may not. */
const INTERRUPTING_MARKER = /^[ \t]*(?:[-*+]|1[.)])[ \t]+\S/;
const QUOTE = /^ {0,3}> ?/;
const DETAILS = /^\s*<details(?:\s[^>]*)?>/i;
const LINK_DEFINITION = /^ {0,3}\[([^\]^][^\]]*)\]:[ \t]*<?((?:https?:|mailto:|file:|[/.#~])[^\s>]*)>?[ \t]*(?:["'(].*)?$/i;
const NOTE_DEFINITION = /^ {0,3}\[\^([^\]\s]+)\]:[ \t]*(.*)$/;
const ALERT = /^\[!(note|tip|important|warning|caution)\]\s*$/i;
/** Deeper nesting than anyone writes; stops hostile input from exhausting the stack. */
const MAX_DEPTH = 24;

/** Width of the leading white space, with tabs reaching the next multiple of four. */
function indentOf(line: string): number {
  let width = 0;
  for (const c of line) {
    if (c === " ") width++;
    else if (c === "\t") width += 4 - (width % 4);
    else break;
  }
  return width;
}

/** Removes up to `width` columns of leading white space. */
function outdent(line: string, width: number): string {
  let at = 0;
  let removed = 0;
  while (removed < width && (line[at] === " " || line[at] === "\t")) {
    removed += line[at] === "\t" ? 4 - (removed % 4) : 1;
    at++;
  }
  return " ".repeat(Math.max(0, removed - width)) + line.slice(at);
}

function splitRow(line: string): string[] {
  const text = line.trim().replace(/^\|/, "");
  const cells: string[] = [];
  let cell = "";
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "\\" && text[i + 1] === "|") {
      cell += "|";
      i++;
    } else if (text[i] === "`") {
      // GitHub splits `a | b` inside code too, but nobody who writes it means two cells.
      const ticks = /`+/y;
      ticks.lastIndex = i;
      const run = ticks.exec(text)![0];
      const end = text.indexOf(run, i + run.length);
      const code = end < 0 ? run : text.slice(i, end + run.length);
      cell += code.replaceAll("\\|", "|");
      i += code.length - 1;
    } else if (text[i] === "|") {
      cells.push(cell.trim());
      cell = "";
    } else {
      cell += text[i];
    }
  }
  if (cell.trim()) cells.push(cell.trim());
  return cells;
}

function isDividerRow(line: string | undefined): line is string {
  return !!line && line.includes("|") && line.includes("-") && splitRow(line).every((cell) => /^:?-+:?$/.test(cell));
}

/** Whether a line ends the paragraph above it. */
function startsBlock(line: string, next: string | undefined): boolean {
  return (
    FENCE.test(line) ||
    HEADING.test(line) ||
    RULE.test(line) ||
    QUOTE.test(line) ||
    INTERRUPTING_MARKER.test(line) ||
    DETAILS.test(line) ||
    (line.includes("|") && isDividerRow(next))
  );
}

function parseBlocks(lines: string[], defs: Definitions, live: boolean, depth = 0): { block: Block; from: number; to: number }[] {
  const out: { block: Block; from: number; to: number }[] = [];
  let i = 0;

  const nested = (body: string[]) => parseBlocks(body, defs, live && i >= lines.length, depth + 1).map((found) => found.block);

  const readCode = (mark: string, info: string): Block => {
    const indent = indentOf(lines[i]);
    const lang = info.trim();
    const closing = new RegExp(`^\\s*${mark[0]}{${mark.length},}\\s*$`);
    // Models put ```js inside ```md without a longer outer fence.
    const holdsFences = /^(?:md|mdx|markdown)$/i.test(lang);
    let open = 1;
    const body: string[] = [];
    for (i++; i < lines.length; i++) {
      if (closing.test(lines[i])) {
        if (--open === 0) break;
      } else if (holdsFences && FENCE.exec(lines[i])?.[1].startsWith(mark)) {
        open++;
      }
      body.push(outdent(lines[i], indent));
    }
    // The closing fence arrives one character at a time.
    if (live && i >= lines.length && mark.startsWith((body.at(-1) ?? "-").trim())) body.pop();
    i++;
    return { kind: "code", lang, text: body.join("\n") };
  };

  const readList = (): Block => {
    const first = MARKER.exec(lines[i])![1];
    const style = first.at(-1);
    const items: ListItem[] = [];
    let loose = false;
    while (i < lines.length) {
      const marker = MARKER.exec(lines[i]);
      if (!marker || marker[1].at(-1) !== style || RULE.test(lines[i])) break;
      const at = indentOf(lines[i]);
      const rest = lines[i].slice(marker[0].length);
      const gap = rest.trim() ? indentOf(rest) : 1;
      let inner = at + marker[1].length + (gap > 4 ? 1 : gap);
      const body = [outdent(rest, gap > 4 ? 1 : gap)];
      for (i++; i < lines.length; i++) {
        const line = lines[i];
        const indent = indentOf(line);
        if (!line.trim()) {
          body.push("");
        } else if (indent >= Math.min(inner, at + 2)) {
          // Models indent by two spaces under "1.", where the standard wants three.
          inner = Math.min(inner, indent);
          body.push(outdent(line, inner));
        } else if (body.at(-1) !== "" && !MARKER.test(line) && !startsBlock(line, lines[i + 1])) {
          body.push(line.trimStart());
        } else {
          break;
        }
      }
      const task = /^\[([ xX])\][ \t]+/.exec(body[0]);
      if (task) body[0] = body[0].slice(task[0].length);
      if (body.length > 1 && body.at(-1) === "" && i < lines.length && MARKER.exec(lines[i])?.[1].at(-1) === style) loose = true;
      items.push({ task: task ? task[1] !== " " : null, blocks: nested(body) });
    }
    return { kind: "list", start: first.length > 1 ? Number.parseInt(first, 10) : null, loose, items };
  };

  const readQuote = (): Block => {
    const body: string[] = [];
    while (i < lines.length && QUOTE.test(lines[i])) body.push(lines[i++].replace(QUOTE, ""));
    const alert = ALERT.exec(body[0])?.[1].toLowerCase() ?? null;
    if (alert) body.shift();
    return { kind: "quote", alert, blocks: nested(body) };
  };

  const readTable = (): Block => {
    const header = splitRow(lines[i++]);
    const align = splitRow(lines[i++] ?? "").map(
      (cell): Align => (cell.endsWith(":") ? (cell.startsWith(":") ? "center" : "right") : cell.startsWith(":") ? "left" : undefined),
    );
    const rows: string[][] = [];
    while (i < lines.length && lines[i].includes("|") && !FENCE.test(lines[i])) {
      const cells = splitRow(lines[i++]);
      // Text beyond the last column stays visible instead of being dropped.
      rows.push(header.map((_, k) => (k === header.length - 1 ? cells.slice(k).join(" | ") : (cells[k] ?? ""))));
    }
    return { kind: "table", align, header, rows };
  };

  const readDetails = (): Block => {
    const from = i;
    let open = 0;
    do {
      open += (lines[i].match(/<details\b/gi)?.length ?? 0) - (lines[i].match(/<\/details>/gi)?.length ?? 0);
      i++;
    } while (open > 0 && i < lines.length);
    const inner = lines.slice(from, i).join("\n").replace(DETAILS, "").replace(/<\/details>\s*$/i, "");
    const summary = /^\s*<summary[^>]*>([\s\S]*?)<\/summary>/i.exec(inner);
    return {
      kind: "details",
      summary: summary?.[1].trim() || "Details",
      blocks: nested(inner.slice(summary?.[0].length ?? 0).split("\n")),
    };
  };

  const readNote = (id: string, first: string) => {
    const body = [first];
    for (i++; i < lines.length; i++) {
      const line = lines[i];
      const goesOn = line.trim()
        ? indentOf(line) >= 2 || (body.at(-1) !== "" && !NOTE_DEFINITION.test(line) && !startsBlock(line, lines[i + 1]))
        : i + 1 < lines.length && indentOf(lines[i + 1]) >= 2 && lines[i + 1].trim() !== "";
      if (!goesOn) break;
      body.push(outdent(line, 4));
    }
    defs.notes.set(id, body.join("\n"));
  };

  const readParagraph = (): Block => {
    const from = i++;
    while (i < lines.length && lines[i].trim() && !startsBlock(lines[i], lines[i + 1])) {
      // Only "===" underlines a heading. Models write "---" under a line to draw a rule.
      if (i === from + 1 && /^={3,}\s*$/.test(lines[i])) {
        i++;
        return { kind: "heading", level: 1, text: lines[from].trim() };
      }
      i++;
    }
    return { kind: "paragraph", text: lines.slice(from, i).join("\n").trim() };
  };

  /** A formula on its own lines, from "$$" or "\[" to its partner. Null when it never closes. */
  const readMath = (): Block | null => {
    const start = lines[i].trim();
    const end = start.startsWith("$$") ? "$$" : start.startsWith("\\[") ? "\\]" : null;
    if (!end || start.indexOf(end, 2) >= 0) return null;
    for (let k = i + 1; k < lines.length && lines[k].trim(); k++) {
      if (!lines[k].trimEnd().endsWith(end)) continue;
      const text = lines.slice(i, k + 1).join("\n");
      i = k + 1;
      return { kind: "math", text };
    }
    return null;
  };

  const readBlock = (): Block | null => {
    const line = lines[i];
    if (depth >= MAX_DEPTH) return readParagraph();
    const fence = FENCE.exec(line);
    if (fence && !(fence[1][0] === "`" && fence[2].includes("`"))) return readCode(fence[1], fence[2]);
    if (indentOf(line) >= 4) {
      const from = i;
      while (i < lines.length && (!lines[i].trim() || indentOf(lines[i]) >= 4)) i++;
      return { kind: "code", lang: "", text: lines.slice(from, i).map((l) => outdent(l, 4)).join("\n").trimEnd() };
    }
    const heading = HEADING.exec(line);
    if (heading) {
      i++;
      const text = (heading[2] ?? "").trim();
      return { kind: "heading", level: heading[1].length, text: text.endsWith("#") ? text.replace(/(?:^|[ \t])#+$/, "") : text };
    }
    if (RULE.test(line)) {
      i++;
      return { kind: "rule" };
    }
    if (MARKER.test(line)) return readList();
    if (QUOTE.test(line)) return readQuote();
    if (DETAILS.test(line)) return readDetails();
    const note = NOTE_DEFINITION.exec(line);
    if (note) {
      readNote(note[1], note[2]);
      return null;
    }
    const link = LINK_DEFINITION.exec(line);
    if (link) {
      i++;
      defs.links.set(link[1].trim().toLowerCase(), link[2]);
      return null;
    }
    if (line.includes("|") && isDividerRow(lines[i + 1])) return readTable();
    // The first row of a table that is still streaming in.
    if (live && line.startsWith("|") && i + 2 >= lines.length && /^[\s|:-]*$/.test(lines[i + 1] ?? "")) return readTable();
    return readMath() ?? readParagraph();
  };

  while (i < lines.length) {
    if (!lines[i].trim()) {
      i++;
      continue;
    }
    const from = i;
    const block = readBlock();
    if (block) out.push({ block, from, to: i });
  }
  return out;
}

/** `live` marks text that is still arriving: what it leaves open is shown as if it were already closed. */
export function parseMarkdown(source: string, live = false): MarkdownDocument {
  const lines = (source.includes("\r") ? source.replace(/\r\n?/g, "\n") : source).split("\n");
  const defs: Definitions = { links: new Map(), notes: new Map() };
  // A bullet, number or heading mark whose words are still to come.
  if (live && /^[ \t>]*(?:[-*+]|\d{1,9}[.)]|#{1,6})[ \t]*$/.test(lines.at(-1)!)) lines.pop();
  const blocks = parseBlocks(lines, defs, live).map(({ block, from, to }) => ({ block, source: lines.slice(from, to).join("\n") }));
  return { ...defs, blocks };
}

interface Run {
  kind: "run";
  char: string;
  count: number;
  size: number;
  opens: boolean;
  closes: boolean;
}

const ENTITIES: Record<string, string> = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: "\u00a0", copy: "©", reg: "®", trade: "™", hellip: "…", mdash: "—", ndash: "–",
  lsquo: "‘", rsquo: "’", ldquo: "“", rdquo: "”", laquo: "«", raquo: "»", bull: "•", middot: "·", times: "×", deg: "°", plusmn: "±",
  larr: "←", uarr: "↑", rarr: "→", darr: "↓", check: "✓", euro: "€", pound: "£",
};
const TAGS: Record<string, "strong" | "em" | "del" | "kbd" | "sub" | "sup" | "mark" | "u"> = {
  b: "strong", strong: "strong", i: "em", em: "em", s: "del", del: "del", kbd: "kbd", sub: "sub", sup: "sup", mark: "mark", u: "u", ins: "u",
};
const PUNCTUATION = /[\p{P}\p{S}]/u;
const CJK = /[\p{sc=Han}\p{sc=Hiragana}\p{sc=Katakana}\p{sc=Hangul}\u3000-\u303f\uff00-\uffef]/u;
const MATH = /\$\$[^$]+\$\$|\$(?!\s)[^$\n]*[^\s$]\$(?!\d)/y;
const ANGLE_LINK = /<((?:https?|mailto|file):[^\s<>]+)>/iy;
const TAG = /<(b|strong|i|em|s|del|kbd|sub|sup|mark|u|ins)>/iy;
/** __init__ and __file__ are names in code, not bold. */
const DUNDER = /__[a-z][a-z0-9]*(?:_[a-z0-9]+)*__(?!\w)/y;
const BREAK = /<br\s*\/?>[ \t]*/iy;
const ENTITY = /&(?:#(\d{1,7})|#x([\da-f]{1,6})|([a-z]+));/iy;
const BARE_LINK = /https?:\/\/[^\s<>"`\u3000-\u303f\uff00-\uffef]+/iy;
/** Whatever can start something other than plain text. */
const SPECIAL = /[\\`*_~[\]!<&$]|https?:\/\//gi;
const LONGEST_TARGET = 2000;

function matchAt(pattern: RegExp, src: string, at: number): RegExpExecArray | null {
  pattern.lastIndex = at;
  return pattern.exec(src);
}

/** The "(address "title")" after a link's text, which starts at `at`. Null when it doesn't close on this line. */
function readTarget(src: string, at: number): { href: string; end: number } | null {
  let depth = 0;
  for (let i = at + 1; i < src.length && i < at + LONGEST_TARGET && src[i] !== "\n"; i++) {
    if (src[i] === "\\") i++;
    else if (src[i] === "(") depth++;
    else if (src[i] === ")" && depth-- === 0) {
      const href = src.slice(at + 1, i).trim().replace(/\s+(?:"[^"]*"|'[^']*')$/, "").replace(/^<(.*)>$/, "$1");
      return { href: href.replace(/\\([!-/:-@[-`{-~])/g, "$1"), end: i + 1 };
    }
  }
  return null;
}

/** Drops the punctuation that ends the sentence, not the address. */
function trimBareLink(url: string): string {
  let extra = url.split(")").length - url.split("(").length;
  let end = url.length;
  for (; end > 0; end--) {
    const c = url[end - 1];
    if (c === ")" ? extra-- <= 0 : !".,;:!?'*_~|]".includes(c)) break;
  }
  return url.slice(0, end);
}

function runAt(src: string, at: number): Run {
  const char = src[at];
  let end = at;
  while (src[end] === char) end++;
  const before = src[at - 1] ?? " ";
  const after = src[end] ?? " ";
  const size = end - at;
  // Standard Markdown leaves **「重要」**です and **Note:**text as written; readers expect bold.
  const left = !/\s/.test(after) && ((char === "*" && size > 1) || !PUNCTUATION.test(after) || /\s/.test(before) || PUNCTUATION.test(before) || CJK.test(before));
  const right = !/\s/.test(before) && ((char === "*" && size > 1) || !PUNCTUATION.test(before) || /\s/.test(after) || PUNCTUATION.test(after) || CJK.test(after));
  const run: Run = { kind: "run", char, count: size, size, opens: left, closes: right };
  if (char === "_") {
    run.opens = left && (!right || PUNCTUATION.test(before));
    run.closes = right && (!left || PUNCTUATION.test(after));
  } else if (/\w/.test(before) && /\w/.test(after)) {
    // 2*3*4 and x**2 + y**2 are sums, not emphasis.
    run.opens = false;
  }
  if (char === "~" && size !== 2) run.opens = run.closes = false;
  return run;
}

function pairs(opener: Run, closer: Run): boolean {
  if (opener.char !== closer.char) return false;
  const either = opener.closes || closer.opens;
  return !either || (opener.size + closer.size) % 3 !== 0 || (opener.size % 3 === 0 && closer.size % 3 === 0);
}

function wrap(char: string, size: number, children: (Inline | Run)[]): Inline {
  return { kind: char === "~" ? "del" : size === 2 ? "strong" : "em", children: joinText(children) };
}

/** Turns what is left of the runs back into text and joins neighbouring text. */
function joinText(nodes: (Inline | Run)[]): Inline[] {
  const out: Inline[] = [];
  for (const node of nodes) {
    const plain: Inline = node.kind === "run" ? { kind: "text", text: node.char.repeat(node.count) } : node;
    const last = out.at(-1);
    if (plain.kind === "text" && last?.kind === "text") out[out.length - 1] = { kind: "text", text: last.text + plain.text };
    else out.push(plain);
  }
  return out;
}

/** Pairs up the runs of * _ and ~~ into emphasis. */
function resolveRuns(nodes: (Inline | Run)[], live: boolean): Inline[] {
  const out: (Inline | Run)[] = [];
  const openers: number[] = [];
  nodes.forEach((node, index) => {
    if (node.kind !== "run") {
      out.push(node);
      return;
    }
    const newest = out[openers.at(-1) ?? -1] as Run | undefined;
    // The first half of a closing ** has arrived.
    if (live && index === nodes.length - 1 && node.count === 1 && newest?.char === node.char && newest.count === 2) return;
    while (node.closes && node.count > 0) {
      let k = openers.length - 1;
      const oldest = Math.max(0, openers.length - 64);
      while (k >= oldest && !pairs(out[openers[k]] as Run, node)) k--;
      if (k < oldest) break;
      const opener = out[openers[k]] as Run;
      const size = opener.count >= 2 && node.count >= 2 ? 2 : 1;
      const children = out.splice(openers[k] + 1);
      openers.length = k + 1;
      opener.count -= size;
      node.count -= size;
      if (opener.count === 0) {
        out.pop();
        openers.pop();
      }
      out.push(wrap(node.char, size, children));
    }
    if (node.count === 0) return;
    if (node.opens) openers.push(out.length);
    out.push(node);
  });
  if (live) {
    if (out.at(-1)?.kind === "run") {
      out.pop();
      if (openers.at(-1) === out.length) openers.pop();
    }
    for (const at of openers.reverse()) {
      const opener = out[at] as Run;
      if (opener.count === 2 && opener.char !== "_") out.splice(at, out.length, wrap(opener.char, 2, out.slice(at + 1)));
    }
  }
  return joinText(out);
}

/** The words of some inline content, without its formatting. */
export function inlineText(nodes: Inline[]): string {
  return nodes
    .map((node) => {
      if (node.kind === "text" || node.kind === "code") return node.text;
      if (node.kind === "image") return node.alt;
      if (node.kind === "break") return "\n";
      return "children" in node ? inlineText(node.children) : "";
    })
    .join("");
}

export function parseInline(src: string, defs: Definitions, live = false): Inline[] {
  const out: (Inline | Run)[] = [];
  const brackets: { at: number; node: number; image: boolean; dead: boolean }[] = [];
  const missing = new Set<string>();
  /** Where runs of backticks start, by length, last one first. */
  let ticks: Map<number, number[]> | null = null;
  let text = "";
  let i = 0;

  const push = (node: Inline | Run) => {
    if (text) out.push({ kind: "text", text });
    text = "";
    out.push(node);
  };

  /** `src.indexOf(needle, from)`, looking only once for something that isn't there. */
  const find = (needle: string, from: number): number => {
    if (missing.has(needle)) return -1;
    const at = src.indexOf(needle, from);
    if (at < 0) missing.add(needle);
    return at;
  };

  const readCodeSpan = () => {
    let end = i;
    while (src[end] === "`") end++;
    const size = end - i;
    if (!ticks) {
      ticks = new Map();
      for (const run of [...src.matchAll(/`+/g)].reverse()) {
        const list = ticks.get(run[0].length);
        if (list) list.push(run.index);
        else ticks.set(run[0].length, [run.index]);
      }
    }
    const later = ticks.get(size) ?? [];
    while (later.length > 0 && later.at(-1)! < end) later.pop();
    const close = later.at(-1) ?? -1;
    if (close < 0 && !(live && size < 3 && end < src.length)) {
      if (!live || end < src.length) text += src.slice(i, end);
      i = end;
      return;
    }
    const body = src.slice(end, close < 0 ? src.length : close).replaceAll("\n", " ");
    push({ kind: "code", text: body.startsWith(" ") && body.endsWith(" ") && body.trim() ? body.slice(1, -1) : body });
    i = close < 0 ? src.length : close + size;
  };

  /** Not the index in list[0]. */
  const mayLink = (opener: { at: number; image: boolean }) => opener.image || !/\w/.test(src[opener.at - 2] ?? " ");

  const readClosingBracket = () => {
    const opener = brackets.pop();
    const literal = () => {
      text += "]";
      i++;
    };
    if (!opener || opener.dead) return literal();
    const label = src.slice(opener.at, i);
    if (!opener.image && label.startsWith("^") && (defs.notes.has(label.slice(1)) || /^\^\d{1,3}$/.test(label))) {
      text = "";
      out.length = opener.node;
      push({ kind: "note", id: label.slice(1) });
      i++;
      return;
    }
    let target: { href: string; end: number } | null = null;
    if (src[i + 1] === "(" || (live && i + 1 === src.length && mayLink(opener))) {
      target = readTarget(src, i + 1);
      if (!target && live && !src.includes("\n", i)) {
        // A picture waits for its whole address; a link shows its text at once.
        if (opener.image) {
          text = "";
          out.length = opener.node;
          i = src.length;
          return;
        }
        target = { href: "", end: src.length };
      }
    } else if (defs.links.size > 0) {
      const named = src[i + 1] === "[" ? src.indexOf("]", i + 2) : -1;
      const href = defs.links.get(((named > 0 && src.slice(i + 2, named)) || label).trim().toLowerCase());
      if (href) target = { href, end: named > 0 ? named + 1 : i + 1 };
    }
    if (!target) return literal();
    if (text) out.push({ kind: "text", text });
    text = "";
    const inner = resolveRuns(out.splice(opener.node).slice(1), false);
    if (opener.image) {
      push({ kind: "image", src: target.href, alt: inlineText(inner) });
    } else {
      push({ kind: "link", href: target.href, children: inner.flatMap((node) => (node.kind === "link" ? node.children : [node])) });
      for (const bracket of brackets) if (!bracket.image) bracket.dead = true;
    }
    i = target.end;
  };

  while (i < src.length) {
    const special = matchAt(SPECIAL, src, i);
    if (!special) {
      text += src.slice(i);
      break;
    }
    text += src.slice(i, special.index);
    i = special.index;
    const c = src[i];
    let match: RegExpExecArray | null = null;
    if (c === "\\") {
      const next = src[i + 1] ?? "";
      const formula = next === "(" ? find("\\)", i + 2) : next === "[" ? find("\\]", i + 2) : -1;
      if (formula > 0) {
        text += src.slice(i, formula + 2);
        i = formula + 2;
      } else {
        text += /[\n!-/:-@[-`{-~]/.test(next) ? next : c + next;
        i += 2;
      }
    } else if (c === "`") {
      readCodeSpan();
    } else if (c === "_" && !/\w/.test(src[i - 1] ?? " ") && (match = matchAt(DUNDER, src, i))) {
      text += match[0];
      i += match[0].length;
    } else if (c === "*" || c === "_" || c === "~") {
      const run = runAt(src, i);
      push(run);
      i += run.size;
    } else if (c === "[" || (c === "!" && src[i + 1] === "[")) {
      const image = c === "!";
      if (text) out.push({ kind: "text", text });
      text = "";
      i += image ? 2 : 1;
      brackets.push({ at: i, node: out.length, image, dead: false });
      out.push({ kind: "text", text: image ? "![" : "[" });
    } else if (c === "]") {
      readClosingBracket();
    } else if (c === "$" && (match = matchAt(MATH, src, i))) {
      text += match[0];
      i += match[0].length;
    } else if (c === "&" && (match = matchAt(ENTITY, src, i))) {
      const code = match[1] ? Number(match[1]) : match[2] ? Number.parseInt(match[2], 16) : 0;
      text += match[3] ? (ENTITIES[match[3]] ?? match[0]) : code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : match[0];
      i += match[0].length;
    } else if (c === "<" && (match = matchAt(BREAK, src, i))) {
      push({ kind: "break" });
      i += match[0].length;
    } else if (c === "<" && (match = matchAt(ANGLE_LINK, src, i))) {
      push({ kind: "link", href: match[1], children: [{ kind: "text", text: match[1] }] });
      i += match[0].length;
    } else if (c === "<" && (match = matchAt(TAG, src, i)) && find(`</${match[1]}>`, i) > 0) {
      const from = i + match[0].length;
      const end = find(`</${match[1]}>`, from);
      push({ kind: TAGS[match[1].toLowerCase()], children: parseInline(src.slice(from, end), defs) });
      i = end + match[1].length + 3;
    } else if (/h/i.test(c) && !/\w/.test(src[i - 1] ?? " ") && (match = matchAt(BARE_LINK, src, i))) {
      const url = trimBareLink(match[0]);
      push({ kind: "link", href: url, children: [{ kind: "text", text: url }] });
      i += url.length;
    } else {
      text += c;
      i++;
    }
  }
  const open = brackets.at(-1);
  const waiting = live && open && mayLink(open) && !src.includes("\n", open.at);
  if (text && !(waiting && open.image)) out.push({ kind: "text", text });
  // The start of a link shows its words at once, and a picture nothing until it is whole.
  if (waiting) out.splice(open.node, open.image ? out.length : 1, ...(open.image ? [] : [{ kind: "text" as const, text: "" }]));
  return resolveRuns(out, live);
}
