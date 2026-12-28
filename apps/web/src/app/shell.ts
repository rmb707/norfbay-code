import { hostWindow, parseDeepLink, splitIds } from "../deepLinks";
import { isHostedWebOrigin } from "../daemonTransport";
import type { SubagentLane, ThemeId, Thread, TimelineItem } from "../types";

/** How long a list of models is good for before opening the picker asks for it again. */
export const MODELS_FRESH_MS = 5 * 60_000;

export type PanelTab = "browser" | "terminal" | "agents" | "workspace";

export type WorkspaceSubTab = "pull" | "diff" | "files" | "team" | "harness" | "radar" | "context";

export const VIEW_BY_SUBTAB = {
  pull: "pull_request",
  diff: "changes",
  files: "files",
  team: "team",
  harness: "system",
  radar: "insights",
  context: "insights",
} as const;

export const SUBTAB_BY_VIEW = {
  pull_request: "pull",
  changes: "diff",
  files: "files",
  team: "team",
  system: "harness",
  insights: "radar",
} as const;

const THEMES: ThemeId[] = ["system", "obsidian", "graphite", "t3-rose", "midnight", "light"];

export function normalizeTheme(raw: string | null): ThemeId {
  if (raw === "zinc") return "graphite";
  if (raw === "ocean") return "midnight";
  if (raw === "paper") return "light";
  if (raw && (THEMES.includes(raw as ThemeId) || raw.startsWith("own:"))) return raw as ThemeId;
  return "obsidian";
}

/** Shortcuts a pane handles itself; everything else belongs to the window around it. */
export function isPaneShortcut(e: KeyboardEvent): boolean {
  const key = e.key.toLowerCase();
  if (!e.metaKey && !e.ctrlKey) return key === "escape";
  if (e.altKey) return false;
  return (e.shiftKey ? ["c", "e", "s"] : ["f", "p"]).includes(key);
}

/** A large file or picture lies over the app, so nobody sees what happens in the thread or the side panel. */
export const isCovered = () => document.querySelector("[data-covers-app]") !== null;

/** Shortcuts that open something over it, or change the size of everything. */
export function worksWhenCovered(e: KeyboardEvent): boolean {
  if (!e.metaKey && !e.ctrlKey) return e.key === "Escape" || e.key === "?";
  return (e.shiftKey ? /^[f+?/]$/i : /^[kp,/=0-]$/i).test(e.key);
}

/** Replay a key press in the split view's window. True when it was used there. */
export function forwardToHost(e: KeyboardEvent): boolean {
  const host = hostWindow() as (Window & typeof globalThis) | null;
  const isShortcut = e.metaKey || e.ctrlKey;
  if (!host || !isShortcut || e.defaultPrevented) return false;
  const { key, code, metaKey, ctrlKey, shiftKey, altKey } = e;
  return !host.dispatchEvent(
    new host.KeyboardEvent("keydown", {
      key, code, metaKey, ctrlKey, shiftKey, altKey, bubbles: true, cancelable: true,
    }),
  );
}

/** This page's place among the history entries the app made, so its own shortcuts never leave the app. */
export const historyEntry = (): number => window.history.state?.nbEntry ?? 0;

/** Browser storage can be full or switched off. The app works without it, only forgetting more. */
export function readSetting(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function saveSetting(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {}
}

export const LINK = parseDeepLink(window.location.search);

/** Said when an agent had to stop to read a message. */
export const HANDED_OVER = "This model can't be steered mid-turn, so it's continuing with your message";

/** This window shows one thread and nothing else. */
export const PANE = LINK.pane;

/** Each thread beside the main one is NB Code in a frame, and no page may put the public website in one. */
export const CAN_SPLIT = !isHostedWebOrigin();

/** …inside another window's split view, which already raises alerts and asks for secrets. */
export const EMBEDDED = PANE && hostWindow() !== null;

/** The view to open first: the address wins over the last one used. */
export function initialSelection(): { projectId: string | null; threadId: string | null; split: string[] } {
  if (LINK.threadId || LINK.projectId) {
    return { projectId: LINK.projectId, threadId: LINK.threadId, split: PANE ? [] : LINK.split };
  }
  try {
    const saved = JSON.parse(localStorage.getItem("nb-code:last-selection") || "null");
    const threadId = typeof saved?.threadId === "string" ? saved.threadId : null;
    const split = Array.isArray(saved?.split) ? saved.split.filter((x: unknown) => typeof x === "string") : [];
    return {
      projectId: typeof saved?.projectId === "string" ? saved.projectId : null,
      threadId,
      split: splitIds(split, threadId),
    };
  } catch {
    return { projectId: null, threadId: null, split: [] };
  }
}

export function isNativeTauriDesktop(): boolean {
  return (
    typeof window !== "undefined" &&
    (Boolean(window.__nbNativeZoomEnabled) || Boolean(window.__TAURI_INTERNALS__?.invoke))
  );
}

declare global {
  interface Window {
    __nbNativeZoom?: number;
    __nbNativeZoomEnabled?: boolean;
    /** Set by a desktop app that shows notices itself. */
    __nbShowsNotices?: boolean;
    __TAURI_INTERNALS__?: {
      invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
    };
  }
}

/** How long a refresh may take. Without a limit, one that hangs would hold up the next ones. */
export const BACKGROUND_MS = 30_000;

/** How many messages a thread opens with. */
export const NEWEST_PAGE = 60;

export function isLaneActive(l: SubagentLane): boolean {
  return (
    l.status === "running" ||
    l.status === "queued" ||
    l.status === "awaiting_approval"
  );
}

/** A message as it is shown until its saved copy arrives. */
export function unsentMessage(projectId: string, content: string): TimelineItem {
  return {
    id: `opt_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`,
    project_id: projectId,
    epoch_id: "",
    role: "user",
    content,
    metadata_json: "{}",
    tokens_in: 0,
    tokens_out: 0,
    cached_tokens: 0,
    created_at: new Date().toISOString(),
  };
}

/** Shared, so an empty list is the same list on every render. */
export const NONE: never[] = [];

/** How a new thread starts. */
export const USUAL: Pick<Thread, "mode" | "agent_mode" | "speed"> = { mode: "build", agent_mode: "", speed: "" };
