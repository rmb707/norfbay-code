import { useEffect, useSyncExternalStore } from "react";
import { ApiError, errorText } from "../api";
import type { ChangedFile } from "../types";
import { readPatches, type Compared, type FilePatch } from "./changes";

/** Git gets the names on its command line, and the answer should not take long to arrive. */
const AT_ONCE = 60;
/** A file with more changed lines is read on its own, so the others don't wait for it. */
const LARGE = 4000;

type Read = { patch: FilePatch } | { error: string };
/** `round` counts how often it was asked for: only the latest answer is about the file as it is. */
type Entry = { read?: Read; asked: boolean; round: number; watchers: number; file: ChangedFile };

/** The text of the changes, read for the files that are looked at. */
export class Patches {
  private readonly entries = new Map<string, Entry>();
  private readonly listeners = new Set<() => void>();
  private reading: Promise<void> | null = null;

  constructor(private readonly of: Compared) {}

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  get = (path: string) => this.entries.get(path)?.read;

  /** Reads the file's changes now and whenever they may be different, until the answer is called. */
  watch(file: ChangedFile): () => void {
    const entry = this.entries.get(file.path) ?? { asked: false, round: 0, watchers: 0, file };
    entry.file = file;
    entry.watchers++;
    this.entries.set(file.path, entry);
    void this.read();
    return () => void entry.watchers--;
  }

  /** The files may have changed. What is on screen stays until the new text is there. */
  renew(files: ChangedFile[]): Promise<void> {
    const now = new Map(files.map((file) => [file.path, file]));
    for (const [path, entry] of this.entries) {
      const file = now.get(path);
      if (!file || entry.watchers === 0) this.entries.delete(path);
      else Object.assign(entry, { asked: false, file });
    }
    return this.read();
  }

  async load(file: ChangedFile): Promise<FilePatch | undefined> {
    const done = this.watch(file);
    await this.read();
    done();
    const read = this.get(file.path);
    return read && "patch" in read ? read.patch : undefined;
  }

  retry(file: ChangedFile) {
    const entry = this.entries.get(file.path);
    if (entry) Object.assign(entry, { asked: false, read: undefined });
    void this.read();
  }

  /** Everything asked for in the same moment is read together. */
  private read(): Promise<void> {
    this.reading ??= Promise.resolve().then(async () => {
      this.reading = null;
      const wanted = [...this.entries.values()].filter((entry) => !entry.asked && entry.watchers > 0);
      wanted.forEach((entry) => Object.assign(entry, { asked: true, round: entry.round + 1 }));
      const large = wanted.filter(({ file }) => file.additions + file.deletions > LARGE);
      const small = wanted.filter((entry) => !large.includes(entry));
      const batches = large.map((entry) => [entry]);
      for (let at = 0; at < small.length; at += AT_ONCE) batches.push(small.slice(at, at + AT_ONCE));
      await Promise.all(batches.map((batch) => this.readBatch(batch)));
    });
    return this.reading;
  }

  private async readBatch(asked: Entry[]) {
    const rounds = asked.map((entry) => entry.round);
    const latest = () => asked.filter((entry, at) => entry.round === rounds[at]);
    try {
      const patches = await readPatches(this.of, asked.flatMap(({ file }) => (file.old_path ? [file.path, file.old_path] : [file.path])));
      for (const entry of latest()) {
        // Without an entry the file has no changes anymore, and the next list will leave it out.
        const patch = patches[entry.file.path] ?? { patch: "", hunks: [], binary: false, truncated: false };
        const before = entry.read && "patch" in entry.read ? entry.read.patch : null;
        if (!before || !isSame(before, patch)) entry.read = { patch };
      }
    } catch (err) {
      // Git gives no answer at all when it can't read one of the files. The others have one.
      if (err instanceof ApiError && asked.length > 1) return void (await Promise.all(latest().map((entry) => this.readBatch([entry]))));
      for (const entry of latest()) entry.read = { error: errorText(err) };
    }
    this.listeners.forEach((listener) => listener());
  }
}

const isSame = (a: FilePatch, b: FilePatch) =>
  a.patch === b.patch && a.hunks.length === b.hunks.length && a.hunks.every((hunk, at) => hunk.patch_text === b.hunks[at].patch_text && hunk.staged === b.hunks[at].staged);

export function usePatch(patches: Patches, file: ChangedFile) {
  useEffect(() => patches.watch(file), [patches, file.path]);
  return useSyncExternalStore(patches.subscribe, () => patches.get(file.path));
}
