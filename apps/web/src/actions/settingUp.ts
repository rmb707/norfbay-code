import { useSyncExternalStore } from "react";
import type { ActionRun } from "./actions";

/** Threads whose separate copy is being set up. Their agent waits for it. */
const threads = new Set<string>();
const listeners = new Set<() => void>();

export function noteSetup(run: ActionRun) {
  if (run.action !== "setup" || !run.thread_id) return;
  if (run.status === "running") threads.add(run.thread_id);
  else threads.delete(run.thread_id);
  listeners.forEach((listen) => listen());
}

function subscribe(listen: () => void) {
  listeners.add(listen);
  return () => void listeners.delete(listen);
}

export const useSettingUp = (threadId: string) => useSyncExternalStore(subscribe, () => threads.has(threadId));
