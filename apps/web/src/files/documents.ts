import { useEffect, useSyncExternalStore } from "react";
import { ApiError, errorText } from "../api";
import { readFile, saveFile, type OpenedFile, type Place } from "./fileApi";
import { restingEditors } from "./restingEditors";

// Every open file, outside React: it goes on saving while someone looks at something else.

export type SaveState = "saved" | "unsaved" | "saving" | "failed" | "conflict";

export interface FileDocument {
  file: OpenedFile;
  /** The text to show. The editor is ahead of it while someone types. */
  text: string;
  /** Goes up when `text` changed for another reason than typing, for the editor to take over. */
  revision: number;
  /** Undo brings back the text from before the last revision. */
  undoable: boolean;
  state: SaveState;
  /** Why the last save failed. */
  problem: string;
  /** The file's encoding lacks a character that was typed. */
  needsUtf8: boolean;
  /** What the file holds now, when the text here is different. Null when it was deleted. */
  other: { text: string; version: string } | null;
}

export interface Opened {
  doc: FileDocument | null;
  error: string;
}

interface Entry {
  place: Place;
  path: string;
  shown: Opened;
  /** Reads what was typed since `shown`. Not on every key: a file can have five megabytes. */
  typed: (() => string) | null;
  /** Counts what was typed, to see whether there is more since a save began. */
  edits: number;
  timer?: number;
  busy: boolean;
  /** The latest save, for whoever has to wait for it. */
  saving?: Promise<void>;
  /** Goes away once everything is saved, unless it is opened again before. */
  closing: boolean;
  asUtf8: boolean;
}

const SAVE_AFTER_MS = 600;
const RETRY_AFTER_MS = 8000;
const LOOK_EVERY_MS = 2500;
const UNSAVED_KEY = "nb-unsaved-files:v1";
const UNSAVED_KEPT = 12;
/** Browsers finish a request of a closing page only when it is small. */
const LAST_SAVE_CHARS = 20_000;
const NOTHING: Opened = { doc: null, error: "" };

const entries = new Map<string, Entry>();
const listeners = new Set<() => void>();

export const documentKey = (place: Place, path: string) => `${place.projectId}:${place.threadId ?? ""}:${path}`;

function show(entry: Entry, change: Partial<FileDocument>) {
  if (!entry.shown.doc) return;
  // A text kept from before would look like a change of someone's own the next time.
  if (change.state === "saved") writeUnsaved(documentKey(entry.place, entry.path), null);
  entry.shown = { doc: { ...entry.shown.doc, ...change }, error: "" };
  listeners.forEach((listener) => listener());
}

/** The text of a file with everything that was typed. */
export const currentText = (key: string) => {
  const entry = entries.get(key);
  return entry ? textOf(entry) : "";
};

/** What a request about the text of an open file has to say. */
export function savedPlace(key: string) {
  const entry = entries.get(key);
  const file = entry?.shown.doc?.file;
  return entry && file ? { place: entry.place, path: file.rel_path ?? entry.path, version: file.version } : null;
}

const textOf = (entry: Entry) => entry.typed?.() ?? entry.shown.doc?.text ?? "";
/** Nothing was typed that the file doesn't have, or didn't have before someone else changed or deleted it. */
const isUntouched = (entry: Entry, doc: FileDocument) => doc.state === "saved" || textOf(entry) === doc.file.content;
/** Nobody misses the text here. When the file was deleted, this is the last copy of what was typed and saved before. */
const isDone = (entry: Entry, doc: FileDocument) => isUntouched(entry, doc) && (doc.state !== "conflict" || doc.other !== null || entry.edits === 0);

// ---- Texts that could not be saved, kept on this device until they are ----

interface Unsaved {
  text: string;
  version: string;
}

function readUnsaved(): Record<string, Unsaved> {
  try {
    return JSON.parse(localStorage.getItem(UNSAVED_KEY) ?? "{}") ?? {};
  } catch {
    return {};
  }
}

/** Whether it worked: a browser keeps only a few megabytes. */
function writeUnsaved(key: string, unsaved: Unsaved | null): boolean {
  const all = readUnsaved();
  if (!unsaved && !(key in all)) return true;
  delete all[key];
  if (unsaved) all[key] = unsaved;
  try {
    localStorage.setItem(UNSAVED_KEY, JSON.stringify(Object.fromEntries(Object.entries(all).slice(-UNSAVED_KEPT))));
    return true;
  } catch {
    return false;
  }
}

function keep(key: string, entry: Entry): boolean {
  const doc = entry.shown.doc;
  return !doc || doc.state === "saved" || writeUnsaved(key, isDone(entry, doc) ? null : { text: textOf(entry), version: doc.file.version });
}

// ---- Opening ----

function documentOf(file: OpenedFile): FileDocument {
  return { file, text: file.content ?? "", revision: 0, undoable: false, state: "saved", problem: "", needsUtf8: false, other: null };
}

async function open(place: Place, path: string) {
  const key = documentKey(place, path);
  const known = entries.get(key);
  if (known) known.closing = false;
  if (known?.shown.doc) return look(key);
  if (known?.busy) return;
  const entry: Entry = known ?? { place, path, shown: NOTHING, typed: null, edits: 0, busy: false, closing: false, asUtf8: false };
  entries.set(key, entry);
  entry.busy = true;
  try {
    const file = (await readFile(place, path)) as OpenedFile;
    entry.shown = { doc: documentOf(file), error: "" };
    const unsaved = file.content === null || file.read_only ? undefined : readUnsaved()[key];
    if (unsaved && unsaved.text === file.content) writeUnsaved(key, null);
    else if (unsaved) {
      const other = { text: file.content!, version: file.version };
      entry.shown.doc = { ...entry.shown.doc!, text: unsaved.text, state: unsaved.version === file.version ? "unsaved" : "conflict", other };
      if (unsaved.version === file.version) saveSoon(key, entry);
    }
  } catch (err) {
    entry.shown = { doc: null, error: errorText(err) };
  } finally {
    entry.busy = false;
  }
  listeners.forEach((listener) => listener());
}

/** Takes over what someone else changed in the file, unless something was typed here too. */
function meet(entry: Entry, file: OpenedFile | null) {
  const doc = entry.shown.doc;
  if (!doc) return;
  const mine = textOf(entry);
  // A file that was gone for a while is in conflict, also when nothing was typed.
  if (file && (isUntouched(entry, doc) || file.content === mine)) {
    const same = file.content === mine;
    entry.typed = null;
    show(entry, { file, text: file.content ?? "", revision: doc.revision + (same ? 0 : 1), undoable: false, state: "saved", problem: "", other: null });
  } else if (!file || file.content !== null) {
    window.clearTimeout(entry.timer);
    show(entry, { state: "conflict", problem: "", other: file && { text: file.content!, version: file.version } });
  }
}

/** Takes over what changed in the file on the computer. */
export async function look(key: string) {
  const entry = entries.get(key);
  const doc = entry?.shown.doc;
  if (!entry || !doc || entry.busy) return;
  // A deleted file may come back just as it was.
  const known = doc.state === "conflict" ? doc.other?.version : doc.file.version;
  const edits = entry.edits;
  try {
    const answer = await readFile(entry.place, entry.path, known);
    // What was typed or saved meanwhile decides itself what to do with a changed file.
    if (!("unchanged" in answer) && !entry.busy && edits === entry.edits) meet(entry, answer);
  } catch (err) {
    if (err instanceof ApiError && err.status === 404 && !entry.busy && doc.file.content !== null) meet(entry, null);
  }
}

// ---- Saving ----

export function edit(key: string, read: () => string) {
  const entry = entries.get(key);
  if (!entry?.shown.doc) return;
  entry.typed = read;
  entry.edits++;
  if (entry.shown.doc.state === "conflict") return;
  if (entry.shown.doc.state !== "unsaved" && !entry.busy) show(entry, { state: "unsaved", problem: "" });
  saveSoon(key, entry);
}

function saveSoon(key: string, entry: Entry, delay = SAVE_AFTER_MS) {
  window.clearTimeout(entry.timer);
  entry.timer = window.setTimeout(() => void save(key), delay);
}

export async function save(key: string, closing = false): Promise<void> {
  const entry = entries.get(key);
  const doc = entry?.shown.doc;
  if (!entry || !doc || entry.busy || doc.state === "saved" || doc.state === "conflict") return;
  await (entry.saving = send(key, entry, doc, closing));
}

async function send(key: string, entry: Entry, doc: FileDocument, closing: boolean) {
  window.clearTimeout(entry.timer);
  const { edits, asUtf8 } = entry;
  const content = textOf(entry);
  entry.busy = true;
  show(entry, { state: "saving", problem: "" });
  try {
    const init = closing && content.length < LAST_SAVE_CHARS ? { keepalive: true } : undefined;
    const saved = await saveFile(entry.place, { path: entry.path, content, version: doc.file.version || undefined, format: doc.file.format, asUtf8 }, init);
    entry.busy = false;
    const more = entry.edits !== edits;
    if (!more) entry.typed = null;
    const file = { ...doc.file, version: saved.version, size_bytes: saved.size_bytes, content };
    show(entry, { file, text: content, state: more ? "unsaved" : "saved", needsUtf8: false, other: null });
    if (more) saveSoon(key, entry);
  } catch (err) {
    entry.busy = false;
    if (err instanceof ApiError && err.status === 409) {
      show(entry, { state: "unsaved" });
      await look(key);
      return;
    }
    const needsUtf8 = err instanceof ApiError && err.status === 422;
    const kept = keep(key, entry) ? "Your text is kept on this device." : "Your text is too large to keep on this device, so leave this window open until it is saved.";
    show(entry, { state: "failed", problem: `${errorText(err)} ${kept}`, needsUtf8 });
    // Most likely the connection. What was refused stays refused until something else is typed.
    if (!(err instanceof ApiError) || err.status >= 500) saveSoon(key, entry, RETRY_AFTER_MS);
  }
}

export function saveAsUtf8(key: string) {
  const entry = entries.get(key);
  if (!entry) return;
  entry.asUtf8 = true;
  void save(key);
}

/** Settles a file that changed in two places, or was deleted. */
export function choose(key: string, whose: "mine" | "other") {
  const entry = entries.get(key);
  const doc = entry?.shown.doc;
  if (!entry || !doc) return;
  if (whose === "other" && !doc.other) return show(entry, { state: "saved" });
  if (whose === "other" && doc.other) {
    const { text, version } = doc.other;
    entry.typed = null;
    show(entry, { file: { ...doc.file, version, content: text }, text, revision: doc.revision + 1, undoable: true, state: "saved", other: null });
    return;
  }
  // Based on what is there now, or on nothing: the file comes back when it was deleted.
  show(entry, { file: { ...doc.file, version: doc.other?.version ?? "", content: doc.other?.text ?? "" }, state: "unsaved" });
  void save(key);
}

/** Saves what was typed so far. False when the file doesn't have it afterwards. */
export async function finish(key: string): Promise<boolean> {
  const entry = entries.get(key);
  if (!entry) return true;
  // A save that is running doesn't have what was typed since.
  await entry.saving;
  await save(key);
  return !entry.shown.doc || isDone(entry, entry.shown.doc);
}

/** Lets go of a file. What can't be saved comes back when it is opened again, and stays here if it can't be kept. */
export async function closeDocument(key: string) {
  const entry = entries.get(key);
  if (!entry) return;
  entry.closing = true;
  await finish(key);
  if (!entry.closing || !keep(key, entry)) return;
  window.clearTimeout(entry.timer);
  entries.delete(key);
  restingEditors.delete(key);
}

function saveAll(closing: boolean) {
  for (const [key, entry] of entries) {
    if (closing) keep(key, entry);
    void save(key, closing);
  }
}

window.addEventListener("pagehide", () => saveAll(true));
document.addEventListener("visibilitychange", () => document.visibilityState === "hidden" && saveAll(true));
window.addEventListener("online", () => saveAll(false));

// ---- For components ----

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** Opens a file and keeps up with it for as long as it is on screen. */
export function useDocument(place: Place, path: string): Opened & { key: string; retry: () => void } {
  const key = documentKey(place, path);
  const shown = useSyncExternalStore(subscribe, () => entries.get(key)?.shown ?? NOTHING);
  useEffect(() => {
    void open(place, path);
    const lookAgain = () => document.visibilityState === "visible" && void look(key);
    const timer = window.setInterval(lookAgain, LOOK_EVERY_MS);
    window.addEventListener("focus", lookAgain);
    window.addEventListener("nb-turn-complete", lookAgain);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", lookAgain);
      window.removeEventListener("nb-turn-complete", lookAgain);
    };
  }, [key]);
  return { ...shown, key, retry: () => void open(place, path) };
}

const statesOf = () => [...entries].map(([key, { shown }]) => `${key}\n${shown.doc?.state ?? ""}`).join("\0");

/** Which open files still need attention, by key, for the dots on their tabs. */
export function useSaveStates(): Map<string, SaveState> {
  const all = useSyncExternalStore(subscribe, statesOf);
  return new Map(all.split("\0").map((entry) => entry.split("\n") as [string, SaveState]));
}
