import { sectionsOf } from "../components/DiffFileBody";
import type { ChangedFile } from "../types";
import type { FilePatch } from "./changes";

/** One place where the text is, by the block it is in, its line there, and which one it is in that line. */
export interface Match {
  section: number;
  line: number;
  removed: boolean;
  nth: number;
}

const patternOf = (text: string) => new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");

export function matchesIn(file: ChangedFile, patch: FilePatch, text: string): Match[] {
  const pattern = patternOf(text);
  return sectionsOf({ ...file, ...patch }).flatMap(({ lines }, section) =>
    lines.flatMap(({ kind, body }, line) =>
      kind === "note" ? [] : Array.from(body.matchAll(pattern), (_, nth) => ({ section, line, removed: kind === "del", nth })),
    ),
  );
}

/** Where the text reads in a line, which is in pieces of different colours. */
function rangesIn(code: Element, pattern: RegExp): Range[] {
  const nodes: { node: Text; at: number }[] = [];
  let text = "";
  const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    nodes.push({ node: walker.currentNode as Text, at: text.length });
    text += walker.currentNode.nodeValue;
  }
  return Array.from(text.matchAll(pattern), (match) => {
    const end = match.index + match[0].length;
    const first = nodes.findLast(({ at }) => at <= match.index)!;
    const last = nodes.findLast(({ at }) => at < end)!;
    const range = document.createRange();
    range.setStart(first.node, match.index - first.at);
    range.setEnd(last.node, end - last.at);
    return range;
  });
}

const paint = (name: string, ranges: Range[]) => {
  // Older browsers still go to each match, without the tint.
  if ("highlights" in CSS) CSS.highlights.set(name, new Highlight(...ranges));
};

export const clearPaint = () => ["nb-find", "nb-find-current"].forEach((name) => "highlights" in CSS && CSS.highlights.delete(name));

/** Tints the matches that are drawn. */
export function paintMatches(root: Element, text: string, current: { path: string; match: Match } | null) {
  const pattern = patternOf(text);
  const chosen = current && lineOf(root, current.path, current.match);
  const all: Range[] = [];
  let one: Range | undefined;
  for (const code of root.querySelectorAll("[data-diff-code]")) {
    const ranges = rangesIn(code, pattern);
    if (chosen?.contains(code)) one = ranges[current!.match.nth];
    all.push(...ranges.filter((range) => range !== one));
  }
  paint("nb-find", all);
  paint("nb-find-current", one ? [one] : []);
}

const fileIn = (root: Element, path: string) => root.querySelector(`[data-diff-file="${CSS.escape(path)}"]`);

/** The line on the page. With two columns, a line that didn't change is in both: the new side counts. */
function lineOf(root: Element, path: string, { section, line, removed }: Match) {
  const all = fileIn(root, path)?.querySelectorAll(`[data-diff-line^="${section}:"][data-diff-line$=":${line}"]`);
  return all && (removed ? all[0] : all[all.length - 1]);
}

/** Scrolls to a match, which gets drawn on the way: first its file, then the part of the file, then the line. */
export async function goToMatch(root: Element, path: string, match: Match, signal: AbortSignal): Promise<void> {
  let last: Element | null = null;
  for (const end = performance.now() + 5000; performance.now() < end && !signal.aborted; ) {
    const line = lineOf(root, path, match);
    if (line) return line.scrollIntoView({ block: "center" });
    const parts = fileIn(root, path)?.querySelectorAll<HTMLElement>(`[data-diff-chunk^="${match.section}:"]`) ?? [];
    const part = [...parts].findLast((el) => Number(el.dataset.diffChunk!.split(":")[1]) <= match.line);
    const next = part ?? fileIn(root, path);
    if (next && next !== last) next.scrollIntoView({ block: "start" });
    last = next ?? null;
    await new Promise(requestAnimationFrame);
  }
}
