/** "Show and tell": circle something in any app of the Mac and tell the agent about it. A native helper does that;
 *  the page only turns it on and opens it. See docs/show-and-tell.md. */
import { useCallback, useEffect, useState } from "react";
import { errorText, jsonFetch } from "../api";
import { isOnThisComputer } from "../daemonTransport";
import { combinationOf, written } from "../keyboard/keys";

export interface ShowStatus {
  available: boolean;
  enabled: boolean;
  running: boolean;
  /** As the daemon keeps it: `ctrl+alt+s`. */
  shortcut: string;
  trouble: { what: "shortcut" | "screen_recording" | "microphone" | "start"; text: string } | null;
}

const readStatus = () => jsonFetch<ShowStatus>("/api/show/status");
export const changeShow = (change: { enabled?: boolean; shortcut?: string }) =>
  jsonFetch<ShowStatus>("/api/show/settings", { method: "PUT", body: JSON.stringify(change) });

/** ⌃⌥S. The helper is on a Mac, so these are always the signs of a Mac. */
export const shortcutText = (shortcut: string) => written(shortcut.replace(/\+(up|down|left|right)$/, "+arrow$1"));

/** The shortcut of a key press, or null while only ⌘, Ctrl, Alt or Shift is down. ⌘ and Ctrl are told apart. */
export function shortcutOf(e: KeyboardEvent): string | null {
  // The helper calls the arrows `up` and `left`.
  const key = combinationOf(e)?.split("+").pop()?.replace("arrow", "");
  if (!key) return null;
  return [e.ctrlKey && "ctrl", e.altKey && "alt", e.shiftKey && "shift", e.metaKey && "cmd", key].filter(Boolean).join("+");
}

/** How it stands, for the page of the Mac that runs NB Code. Null on a phone or another computer, and where it can't be had. */
export function useShowAndTell() {
  const [status, setStatus] = useState<ShowStatus | null>(null);
  const refresh = useCallback(() => {
    if (isOnThisComputer()) void readStatus().then(setStatus, () => setStatus(null));
  }, []);
  useEffect(refresh, [refresh]);
  return { status: status?.available ? status : null, setStatus, refresh };
}

/** Opens the chat over the screen for a thread, turning it on first. The daemon keeps the wish until the helper is there. */
export async function openShowAndTell(threadId: string | undefined, onNotify: (message: string) => void) {
  try {
    const now = await readStatus();
    // A helper that was given up on is started again.
    if (!now.enabled || now.trouble?.what === "start") await changeShow({ enabled: true });
    await jsonFetch("/api/show/open", { method: "POST", body: JSON.stringify({ thread_id: threadId }) });
  } catch (err) {
    onNotify(`Show and tell could not be opened: ${errorText(err)}`);
  }
}
