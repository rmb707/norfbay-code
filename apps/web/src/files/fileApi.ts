import { jsonFetch } from "../api";
import { keyed } from "../key";

/** The folder files are opened in: a project's, or a thread's own copy of it. */
export interface Place {
  projectId: string;
  /** Set when the thread works in its own copy. */
  threadId?: string;
  root: string;
}

export interface OpenedFile {
  path: string;
  /** Null for a file outside the project. */
  rel_path: string | null;
  name: string;
  ext: string;
  mime: string;
  kind: "text" | "image" | "video" | "audio" | "pdf" | "archive" | "binary" | "folder";
  size_bytes: number;
  /** Changes with every byte. */
  version: string;
  /** With plain line breaks, whatever the file has. Null when it isn't text. */
  content: string | null;
  truncated: boolean;
  /** Encoding, line breaks and permissions, for bringing it back when it was deleted. */
  format: unknown;
  /** Why it can't be edited here. */
  read_only: string | null;
}

export interface FoundFile {
  name: string;
  rel_path: string;
  abs_path: string;
  dir: string;
}

const address = (place: Place) => `/api/projects/${encodeURIComponent(place.projectId)}/file`;

/** `known` is the version the page has: an unchanged file isn't sent again. */
export function readFile(place: Place, path: string, known?: string) {
  const query = new URLSearchParams({ path });
  if (place.threadId) query.set("thread_id", place.threadId);
  if (known) query.set("known", known);
  return jsonFetch<OpenedFile | { unchanged: true }>(`${address(place)}?${query}`);
}

/** Without a version it creates the file. Answers 409 when the file changed since that version. */
export function saveFile(
  place: Place,
  file: { path: string; content: string; version?: string; format?: unknown; asUtf8?: boolean },
  init?: { keepalive: boolean },
) {
  return jsonFetch<{ path: string; version: string; size_bytes: number }>(address(place), {
    method: "PUT",
    body: JSON.stringify({ path: file.path, content: file.content, version: file.version, format: file.format, as_utf8: file.asUtf8, thread_id: place.threadId }),
    ...init,
  });
}

export const findFiles = (root: string, q: string, recent: string[], limit: number) =>
  jsonFetch<{ files: FoundFile[]; total: number }>(`/api/fs/search?${new URLSearchParams({ root, q, limit: String(limit), recent: recent.join("\n") })}`);

export const listArchive = (path: string) =>
  jsonFetch<{ entries: { path: string; size: number; folder: boolean }[]; more: boolean }>(`/api/fs/archive?${new URLSearchParams({ path })}`);

export const rawUrl = (path: string, version = "") => keyed(`/api/fs/raw?${new URLSearchParams({ path, v: version })}`);
