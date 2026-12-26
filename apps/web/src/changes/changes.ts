import { jsonFetch } from "../api";
import type { ChangedFile, ChangeList, DiffHunk } from "../types";

/** Narrower than this, two columns of code would break every line. */
export const SPLIT_WIDTH = 620;
export const SPLIT_KEY = "nb-diff-side-by-side";

/** What is compared: `uncommitted`, `reply:<id>`, `branch` or `commit:<sha>`. */
export type Source = string;

/** Which changes are read, and how. */
export interface Compared {
  projectId: string;
  threadId?: string;
  from: Source;
  ignoreSpace: boolean;
}

export interface FilePatch {
  patch: string;
  hunks: DiffHunk[];
  binary: boolean;
  truncated: boolean;
}

export interface Commit {
  sha: string;
  subject: string;
  author: string;
  at: string;
  /** A copy of the repository elsewhere has it. */
  pushed: boolean;
  merge: boolean;
}

export interface Reply {
  id: string;
  label: string;
  at: string;
}

export interface Choices {
  commits: Commit[];
  replies: Reply[];
  /** What the branch is compared with. Null when it started nowhere else. */
  base: string | null;
}

const ofProject = (projectId: string) => `/api/projects/${encodeURIComponent(projectId)}`;
const post = <T>(url: string, body: unknown) => jsonFetch<T>(url, { method: "POST", body: JSON.stringify(body) });

function query({ threadId, from, ignoreSpace }: Compared, more: Record<string, string> = {}) {
  return new URLSearchParams({ from, ignore_whitespace: String(ignoreSpace), ...(threadId && { thread_id: threadId }), ...more });
}

export const readChanges = (of: Compared) => jsonFetch<ChangeList>(`${ofProject(of.projectId)}/changes?${query(of)}`);

export const readPatches = ({ projectId, threadId, from, ignoreSpace }: Compared, paths: string[]) =>
  post<{ patches: Record<string, FilePatch> }>(`${ofProject(projectId)}/changes/patches`, {
    thread_id: threadId,
    from,
    ignore_whitespace: ignoreSpace,
    paths,
  }).then(({ patches }) => patches);

/** How often a text is in the changes to each file. Partial when there was too much to search. */
export const findInChanges = (of: Compared, q: string, signal: AbortSignal) =>
  jsonFetch<{ files: Record<string, number>; partial: boolean }>(`${ofProject(of.projectId)}/changes/find?${query(of, { q })}`, { signal });

export const readChoices = (projectId: string, threadId?: string) =>
  jsonFetch<Choices>(`${ofProject(projectId)}/changes/choices${threadId ? `?thread_id=${encodeURIComponent(threadId)}` : ""}`);

/** Takes the last commit back. Its changes stay, staged. */
export const undoCommit = (projectId: string, sha: string, threadId?: string) =>
  post<{ message: string; diff: ChangeList }>(`${ofProject(projectId)}/git/undo-commit`, { sha, thread_id: threadId });

export const draftCommitMessage = (projectId: string, threadId?: string) =>
  post<{ message: string }>(`${ofProject(projectId)}/git/draft-message`, { thread_id: threadId }).then(({ message }) => message);

export const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

export const isNew = ({ status }: Pick<ChangedFile, "status">) => status === "??" || status.includes("A");

export function statusOf(file: Pick<ChangedFile, "status"> & { conflict?: boolean; old_path?: string | null }): { label: string; tone: string } {
  if (file.conflict) return { label: "Conflict", tone: "text-[var(--danger)]" };
  if (file.old_path) return { label: "Renamed", tone: "text-[var(--accent)]" };
  if (isNew(file)) return { label: "New", tone: "text-[var(--success)]" };
  if (file.status.includes("D")) return { label: "Deleted", tone: "text-[var(--danger)]" };
  return { label: "Edited", tone: "text-[var(--warning)]" };
}

/** What discarding a file does, in words. */
export function discardEffect(file: ChangedFile): string {
  const { label } = statusOf(file);
  if (label === "New") return "This deletes the new file.";
  if (label === "Deleted") return "This brings the deleted file back.";
  if (label === "Renamed") return `This gives the file its old name, ${file.old_path}, and its last committed contents.`;
  if (label === "Conflict") return "This keeps your last committed version and drops the other side.";
  if (file.binary) return "This puts the file back to the last commit.";
  const undone = [file.additions > 0 && `${count(file.additions, "added line")} ${file.additions === 1 ? "goes" : "go"} away`, file.deletions > 0 && `${count(file.deletions, "removed line")} ${file.deletions === 1 ? "comes" : "come"} back`];
  return `This puts the file back to the last commit: ${undone.filter(Boolean).join(", ") || "its permissions change back"}${file.staged ? ", also what is staged" : ""}.`;
}

interface Line {
  mark: string;
  text: string;
  at: number;
  /** What Git says about a missing line break after it. */
  note: string;
}

/** The part of a block that changes from `start` on: first what is removed, then what is added. */
function runFrom(lines: Line[], start: number): { removed: Line[]; added: Line[] } {
  let middle = start;
  while (lines[middle]?.mark === "-") middle++;
  let end = middle;
  while (lines[end]?.mark === "+") end++;
  return { removed: lines.slice(start, middle), added: lines.slice(middle, end) };
}

/**
 * A patch with only some of the changed lines of `patch`, which has one block. `picked` gets their place in the block.
 * A line that was replaced goes together with what replaced it. With `reverse` the patch is made to be taken back:
 * lines that aren't picked have to be as they are after the change.
 */
export function partOfPatch(patch: string, picked: (line: number) => boolean, reverse: boolean): string {
  const raw = patch.split("\n");
  const start = raw.findIndex((line) => line.startsWith("@@"));
  const header = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)/.exec(raw[start])!;
  const lines: Line[] = [];
  raw.slice(start + 1).forEach((line, at) => {
    if (line.startsWith("\\")) lines.at(-1)!.note = `\n${line}`;
    else if (line) lines.push({ mark: line[0], text: line.slice(1), at, note: "" });
  });

  const kept: Line[] = [];
  const put = (mark: string, line: Line) => kept.push({ ...line, mark });
  /** The side of an unpicked line that the patched file has. */
  const stays = reverse ? "+" : "-";
  for (let at = 0; at < lines.length; ) {
    const { removed, added } = runFrom(lines, at);
    if (removed.length + added.length === 0) {
      put(" ", lines[at++]);
      continue;
    }
    at += removed.length + added.length;
    if (removed.length === added.length && ![...removed, ...added].some((line) => line.note)) {
      removed.forEach((old, n) => {
        if (picked(old.at) || picked(added[n].at)) {
          put("-", old);
          put("+", added[n]);
        } else put(" ", reverse ? added[n] : old);
      });
      continue;
    }
    for (const line of [...removed, ...added]) {
      if (picked(line.at)) put(line.mark, line);
      else if (line.mark === stays) put(" ", line);
    }
  }

  // Only the last line of a version can be without a line break, and that may be another one now.
  const [lastBefore, lastAfter] = ["+", "-"].map((other) => kept.findLastIndex(({ mark }) => mark !== other));
  const body = kept.flatMap(({ mark, text, note }, at) => {
    const [old, now] = [text + (at === lastBefore ? note : ""), text + (at === lastAfter ? note : "")];
    if (mark !== " ") return mark + (mark === "-" ? old : now);
    return old === now ? ` ${old}` : [`-${old}`, `+${now}`];
  });
  const lengthWithout = (other: string) => body.filter((line) => line[0] !== other).length;
  return [...raw.slice(0, start), `@@ -${header[1]},${lengthWithout("+")} +${header[2]},${lengthWithout("-")} @@${header[3]}`, ...body, ""].join("\n");
}
