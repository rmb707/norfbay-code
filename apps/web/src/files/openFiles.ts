import { useSyncExternalStore } from "react";
import { closeDocument, documentKey, finish } from "./documents";
import type { Place } from "./fileApi";

/** The files open in a folder, and those that were. Kept on this device, so a reload brings them back. */
interface Folder {
  files: string[];
  /** Null shows the list of files. */
  active: string | null;
  /** Newest first. */
  recent: string[];
}

/** Where to go in a file that is being opened. */
export interface FileTarget {
  path: string;
  from?: number;
  to?: number;
  /** Typing starts right away. Only for people who asked for a file by name. */
  focus?: boolean;
}

const KEY = "nb-open-files:v1";
const FOLDERS_KEPT = 40;
const RECENT_KEPT = 30;
const NOTHING: Folder = { files: [], active: null, recent: [] };

const folders = new Map<string, Folder>(Object.entries(readStore()));
const targets = new Map<string, FileTarget>();
const listeners = new Set<() => void>();

function readStore(): Record<string, Folder> {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? "{}") ?? {};
  } catch {
    return {};
  }
}

function change(root: string, next: Folder) {
  folders.delete(root); // The one used last is the last to be forgotten.
  folders.set(root, next);
  try {
    localStorage.setItem(KEY, JSON.stringify(Object.fromEntries([...folders].slice(-FOLDERS_KEPT))));
  } catch {
    // Storage is full or blocked: only this window remembers.
  }
  listeners.forEach((listener) => listener());
}

const folderOf = (root: string) => folders.get(root) ?? NOTHING;

/** The path from the top of the computer, for a file named from the project's folder. */
export function absolutePath(root: string, path: string): string {
  return /^(?:[/\\~]|[a-z]:[/\\])/i.test(path) ? path : `${root}/${path.replace(/^\.\//, "")}`;
}

/** The path from the project's folder, for a file in it. */
export function relativePath(root: string, path: string): string {
  return path.startsWith(`${root}/`) ? path.slice(root.length + 1) : path;
}

export function openFile(root: string, target: FileTarget): void {
  const path = absolutePath(root, target.path);
  const { files, recent } = folderOf(root);
  targets.set(root, { ...target, path });
  change(root, {
    files: files.includes(path) ? files : [...files, path],
    active: path,
    recent: [path, ...recent.filter((other) => other !== path)].slice(0, RECENT_KEPT),
  });
}

// ---- The large window ----

export interface LargeFile {
  place: Place;
  target: FileTarget;
  /** The message that comments on the file go out with. */
  draft: string;
  /** The window whose message box "Add to message" means: that of the app, or of one of its split panes. */
  from: Window;
}

let large: LargeFile | null = null;

/** Shows a file over the app. The side panel keeps what it shows. */
export function openLarge(next: LargeFile): void {
  const { root } = next.place;
  const path = absolutePath(root, next.target.path);
  const before = large;
  large = { ...next, target: { ...next.target, path } };
  if (before) void letGo(before);
  const folder = folderOf(root);
  change(root, { ...folder, recent: [path, ...folder.recent.filter((other) => other !== path)].slice(0, RECENT_KEPT) });
}

export function closeLarge(): void {
  const before = large;
  large = null;
  listeners.forEach((listener) => listener());
  if (before) void letGo(before);
}

export function moveToSidePanel(): void {
  const before = large;
  if (!before) return;
  large = null;
  openFile(before.place.root, { path: before.target.path, focus: before.target.focus });
}

/** A file that can't be saved stays among the open files, where its tab shows that, and `nb-file-waits` tells the app. */
async function letGo({ place, target: { path } }: LargeFile) {
  const key = documentKey(place, path);
  const isSaved = await finish(key);
  if (large && documentKey(large.place, large.target.path) === key) return;
  const folder = folderOf(place.root);
  const isOpen = folder.files.includes(path);
  if (isSaved) {
    if (!isOpen) void closeDocument(key);
    return;
  }
  if (!isOpen) change(place.root, { ...folder, files: [...folder.files, path], active: path });
  window.dispatchEvent(new CustomEvent("nb-file-waits", { detail: path }));
}

/** The file in the large window right now. */
export const largeNow = () => large;
export const useLarge = () => useSyncExternalStore(subscribe, () => large);

export function closeFile(root: string, path: string): void {
  const folder = folderOf(root);
  const at = folder.files.indexOf(path);
  const files = folder.files.filter((other) => other !== path);
  change(root, { ...folder, files, active: folder.active === path ? (files[Math.min(at, files.length - 1)] ?? null) : folder.active });
}

export function showFileList(root: string): void {
  change(root, { ...folderOf(root), active: null });
}

export const recentFiles = (root: string) => folderOf(root).recent;

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export const useOpenFiles = (root: string) => useSyncExternalStore(subscribe, () => folderOf(root));
/** A new object each time a file is opened, also when it was open already. */
export const useTarget = (root: string) => useSyncExternalStore(subscribe, () => targets.get(root));
