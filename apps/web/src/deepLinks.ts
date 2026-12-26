import type { Thread, ThreadTreeNode } from "./types";

export type LinkPanel = "diff" | "browser" | "agents" | "terminal" | "files";

export interface DeepLink {
  threadId: string | null;
  projectId: string | null;
  panel: LinkPanel | null;
  /** A helper of the thread, opened beside it. */
  laneId: string | null;
  settings: "notifications" | "phone" | "usage" | null;
  /** The part of the Usage settings a link leads to. */
  tab: "plans" | null;
  /** Render one thread and nothing else (used by split view and pop-outs). */
  pane: boolean;
  /** Extra threads shown beside the main one. */
  split: string[];
}

export const MAX_SPLIT_PANES = 3;

const PANELS: readonly LinkPanel[] = ["diff", "browser", "agents", "terminal", "files"];

export function parseDeepLink(search: string): DeepLink {
  const params = new URLSearchParams(search);
  const id = (key: string) => params.get(key)?.trim() || null;
  const threadId = id("thread");
  const panel = params.get("panel") as LinkPanel | null;
  const settings = params.get("settings");
  return {
    threadId,
    projectId: id("project"),
    panel: panel && PANELS.includes(panel) ? panel : null,
    laneId: threadId && id("lane"),
    settings: settings === "notifications" || settings === "phone" || settings === "usage" ? settings : null,
    tab: settings === "usage" && params.get("tab") === "plans" ? "plans" : null,
    pane: params.get("pane") === "1" && Boolean(threadId),
    split: splitIds((params.get("split") ?? "").split(","), threadId),
  };
}

/** Kept for this window and its split panes, until Usage has opened on it. */
const USAGE_TAB = "nb-code:usage-tab";
export const wantPlansAndLimits = () => sessionStorage.setItem(USAGE_TAB, "plans");
export const plansAndLimitsWanted = () => sessionStorage.getItem(USAGE_TAB) === "plans";
export const plansAndLimitsShown = () => sessionStorage.removeItem(USAGE_TAB);

/** Opens the settings on what is left of the plans, from anywhere. */
export function openPlansAndLimits() {
  wantPlansAndLimits();
  // The event of the keyboard command "Usage".
  window.dispatchEvent(new CustomEvent("nb-command", { detail: "usage" }));
}

// The address is rewritten as soon as a thread opens, long before the settings are on screen.
if (typeof window !== "undefined" && parseDeepLink(window.location.search).tab) wantPlansAndLimits();

/** Unique ids, without the main thread, capped at the pane limit. */
export function splitIds(ids: string[], mainId: string | null): string[] {
  const clean = ids.map((x) => x.trim()).filter((x) => x && x !== mainId);
  return Array.from(new Set(clean)).slice(0, MAX_SPLIT_PANES);
}

export function buildDeepLink(link: Partial<DeepLink>): string {
  const params = new URLSearchParams();
  if (link.projectId) params.set("project", link.projectId);
  if (link.threadId) params.set("thread", link.threadId);
  if (link.panel) params.set("panel", link.panel);
  if (link.pane) params.set("pane", "1");
  let query = params.toString();
  // Thread ids are URL-safe, so keep the comma readable.
  if (link.split?.length) query += `&split=${link.split.map(encodeURIComponent).join(",")}`;
  return query ? `${window.location.pathname}?${query}` : window.location.pathname;
}

/** The thread that something happened in last. Settling one counts as such, so those that were put away are left out. */
export function latestThread(threads: ThreadTreeNode[] = []): Thread | undefined {
  return threads
    .map((tn) => tn.thread)
    .filter((it) => it.status !== "completed" && it.status !== "archived")
    .reduce<Thread | undefined>((last, it) => (last && last.updated_at >= it.updated_at ? last : it), undefined);
}

/** The thread a project opens at, or none for its start page: when it has no thread, or when words typed there still wait. */
export function landingThread(threads: ThreadTreeNode[] | undefined, wordsWait: boolean): Thread | undefined {
  return wordsWait ? undefined : latestThread(threads);
}

export function threadUrl(threadId: string): string {
  return `${window.location.origin}${buildDeepLink({ threadId })}`;
}

/** The window that hosts this pane, when it is one of split view's frames. */
export function hostWindow(): Window | null {
  return window.parent !== window ? window.parent : null;
}

export interface OpenThreadRequest {
  threadId: string;
  panel?: LinkPanel;
}

/** From a pane: open a thread in the full app (the split's host, or a new window). */
export function openInMainWindow(req: OpenThreadRequest) {
  const host = hostWindow();
  if (host) {
    host.dispatchEvent(new CustomEvent("nb-open-thread", { detail: req }));
  } else {
    openWindow("show_in_main_window", req, buildDeepLink(req));
  }
}

/** Gives a thread a window of its own on the desktop, and a tab of its own in a browser. */
export function openThreadWindow(threadId: string) {
  openWindow("open_thread_window", { threadId }, buildDeepLink({ threadId, pane: true }));
}

/** A desktop app from before it could do this opens the browser instead. */
function openWindow(command: string, args: OpenThreadRequest, link: string) {
  const inBrowser = () => void window.open(link, "_blank", "noopener");
  const invoke = window.__TAURI_INTERNALS__?.invoke;
  if (invoke) invoke(command, { ...args }).catch(inBrowser);
  else inBrowser();
}

/** True while someone is actually looking at this window (or a pane inside it). */
export function windowIsWatched(): boolean {
  const top = hostWindow() ?? window;
  return !document.hidden && top.document.hasFocus();
}
