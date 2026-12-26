import { useSyncExternalStore } from "react";
import { errorText, jsonFetch } from "../api";

export interface AlertRules {
  needs_you: boolean;
  failed: boolean;
  finished: boolean;
  finished_after_secs: number;
  watched: boolean;
  /** Times on the clock of the computer that runs NB Code. */
  quiet_hours: { on: boolean; from: string; to: string };
  hide_text: boolean;
}

export interface AlertDevice {
  id: string;
  name: string;
  sound: boolean;
  added_at: string;
  problem: string | null;
  desktop_app: boolean;
}

export interface Alerts {
  rules: AlertRules;
  /** Nobody has changed the rules yet. */
  rules_saved: boolean;
  muted_threads: Array<{ id: string; title: string }>;
  muted_projects: Array<{ id: string; title: string }>;
  devices: AlertDevice[];
  /** An earlier version showed notices in the desktop app without asking. */
  desktop_app_from_before: boolean;
  /** The desktop app shows in the menu bar how many agents work. */
  menu_bar: boolean;
  /** Threads with a notice that still counts. */
  open: string[];
}

/** What the daemon knows about notices, the same for every device. Null until it has answered. */
let alerts: Alerts | null = null;
const listeners = new Set<() => void>();

function set(next: Alerts) {
  alerts = next;
  listeners.forEach((listener) => listener());
  return next;
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export const useAlerts = () => useSyncExternalStore(subscribe, () => alerts);

export const loadAlerts = async () => set(await jsonFetch<Alerts>("/api/alerts"));

/** Every change answers with everything as it is now. */
export const changeAlerts = async (method: "PUT" | "POST" | "DELETE", path: string, body?: object) =>
  set(await jsonFetch<Alerts>(`/api/alerts/${path}`, { method, body: body && JSON.stringify(body) }));

export const isMuted = (now: Alerts | null, threadId: string, projectId: string) =>
  !!now && (now.muted_threads.some((t) => t.id === threadId) || now.muted_projects.some((p) => p.id === projectId));

export const mutedNow = (threadId: string, projectId: string) => isMuted(alerts, threadId, projectId);

type Mutable = { thread_id: string } | { project_id: string };

export const mute = (what: Mutable, muted: boolean) => changeAlerts("PUT", "muted", { ...what, muted });

/** Sent to the window with the text to show, for what starts in a menu that is gone when it is done. */
export const MUTE_DONE = "nb-mute-done";

export async function toggleMute(what: Mutable[], muted: boolean) {
  const name = what.length > 1 ? `${what.length} threads` : "thread_id" in what[0] ? "this thread" : "this project";
  let detail = { text: muted ? `No more notifications from ${name}` : `Notifications from ${name} are on again`, failed: false };
  try {
    for (const one of what) await mute(one, muted);
  } catch (e) {
    detail = { text: `Could not ${muted ? "mute" : "unmute"} ${name}: ${errorText(e)}`, failed: true };
  }
  window.dispatchEvent(new CustomEvent(MUTE_DONE, { detail }));
}
