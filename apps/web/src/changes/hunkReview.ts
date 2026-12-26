import type { ChangedFile, DiffHunk } from "../types";
import type { FilePatch } from "./changes";

export interface HunkRef {
  key: string;
  filePath: string;
  /** Its place in the file. */
  section: number;
  hunk: DiffHunk;
}

/** Everything but the line numbers, which move when an earlier part is taken back. */
function patchBody(header: string, patchText: string): string {
  const lines = patchText.replace(/\r\n/g, "\n").split("\n");
  const at = lines.findIndex((line) => line.startsWith("@@"));
  if (at === -1) return (patchText || header).replace(/\r\n/g, "\n").replace(/\n+$/, "");
  const body = lines.slice(at + 1).join("\n").replace(/\n+$/, "");
  return body || header;
}

/** The lines a part adds and takes away, each with its sign. */
export function changedLines(patchText: string): string[] {
  const lines = patchText.split("\n");
  return lines.slice(lines.findIndex((line) => line.startsWith("@@")) + 1).filter((line) => /^[+-]/.test(line));
}

/** What someone needs to put a part back by hand: the lines it adds, or which ones it takes away. */
export function textOfPart(patchText: string): string {
  const lines = changedLines(patchText);
  const added = lines.filter((line) => line.startsWith("+")).map((line) => line.slice(1));
  return (added.length > 0 ? added : lines).join("\n");
}

function fnv1a(input: string, seed: number): string {
  let hash = seed >>> 0;
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash.toString(16).padStart(8, "0");
}

/**
 * A key for each part of a file: what it changes, not where. So a part stays reviewed when it is staged or others are
 * taken back, and is new again when it changes itself. The same change twice in a file gets two keys.
 */
export function hunkKeys(filePath: string, hunks: Pick<DiffHunk, "header" | "patch_text">[]): string[] {
  const seen = new Map<string, number>();
  return hunks.map((hunk) => {
    const source = `${filePath}\0${patchBody(hunk.header, hunk.patch_text)}`;
    const key = `${fnv1a(source, 0x811c9dc5)}${fnv1a(source, 0x9e3779b1)}`;
    const again = seen.get(key) ?? 0;
    seen.set(key, again + 1);
    return again ? `${key}-${again}` : key;
  });
}

export function flattenHunks(files: ChangedFile[], getPatch: (path: string) => FilePatch | undefined): HunkRef[] {
  return files.flatMap((file) => {
    const hunks = file.binary || file.conflict ? [] : (getPatch(file.path)?.hunks ?? []);
    const keys = hunkKeys(file.path, hunks);
    return hunks
      .map((hunk, at) => ({ key: keys[at], filePath: file.path, section: at, hunk }))
      // Letters that aren't UTF-8 can't be put back, so these parts have no buttons.
      .filter(({ hunk }) => !hunk.patch_text.includes("\uFFFD"));
  });
}

export function nextHunkIndex(hunks: HunkRef[], currentKey: string | null, direction: 1 | -1): number {
  if (hunks.length === 0) return -1;
  const current = currentKey === null ? -1 : hunks.findIndex((ref) => ref.key === currentKey);
  if (current === -1) return direction === 1 ? 0 : hunks.length - 1;
  return (current + direction + hunks.length) % hunks.length;
}

/** The next one nobody looked at yet, after `afterKey` and then from the top. Null when there is no other. */
export function nextUnreviewedHunk(hunks: HunkRef[], reviewed: ReadonlySet<string>, afterKey: string): HunkRef | null {
  const start = hunks.findIndex((ref) => ref.key === afterKey) + 1;
  return [...hunks.slice(start), ...hunks.slice(0, start)].find((ref) => ref.key !== afterKey && !reviewed.has(ref.key)) ?? null;
}
