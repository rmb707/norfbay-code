import { useEffect, useRef } from "react";
import { hostWindow } from "../deepLinks";
import { combinationOf, COMMANDS, isChanged, loadShortcuts, MAC, press, useShortcuts, userOf } from "./keys";

const RUN = "nb-command";
/** The settings page takes the next key press for itself. */
let recorder: ((e: KeyboardEvent) => void) | null = null;

export function recordKeys(take: (e: KeyboardEvent) => void): () => void {
  recorder = take;
  return () => {
    if (recorder === take) recorder = null;
  };
}

/**
 * The app listens to the standard keys. This runs before it: changed keys are passed on as the standard ones, and
 * standard keys that now belong to nothing are kept from it.
 */
export function listenForShortcuts() {
  window.addEventListener("keydown", (e) => {
    if (!e.isTrusted) return;
    const stop = () => {
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    if (recorder) {
      stop();
      recorder(e);
      return;
    }
    const keys = combinationOf(e);
    if (!keys || !(e.metaKey || e.ctrlKey || /^(shift\+|alt\+)*f\d+$/.test(keys))) return;
    const target = e.target instanceof Element ? e.target : document.body;
    const inTerminal = Boolean(target.closest(".xterm"));
    // Ctrl with a letter belongs to the program in the terminal.
    if (inTerminal && !MAC && e.ctrlKey && !e.shiftKey && !e.altKey) return;
    const inMessageBox = Boolean(target.closest("[data-composer-shell]"));
    const here = (group: string) => group !== "Message box" || inMessageBox;

    const command = userOf(keys);
    if (command && here(command.group)) {
      if (command.keys.includes(keys)) return;
      stop();
      if (command.keys.length > 0) press(command.keys[0], inTerminal ? window : target, e.repeat);
      else if (!e.repeat) window.dispatchEvent(new CustomEvent(RUN, { detail: command.id }));
      return;
    }
    const before = COMMANDS.find((other) => other.keys.includes(keys));
    if (before && isChanged(before) && here(before.group)) e.stopImmediatePropagation();
  }, true);
}

/** Keeps the keys current and runs the commands that have no standard keys. A split view leaves those it doesn't know to its window. */
export function useKeyboard(run: Record<string, (() => void) | undefined>, isPane: boolean) {
  useShortcuts();
  const latest = useRef(run);
  latest.current = run;

  useEffect(() => {
    const onCommand = (e: Event) => {
      const id = (e as CustomEvent<string>).detail;
      if (latest.current[id]) latest.current[id]();
      else if (isPane) hostWindow()?.dispatchEvent(new CustomEvent(RUN, { detail: id }));
    };
    window.addEventListener(RUN, onCommand);
    return () => window.removeEventListener(RUN, onCommand);
  }, [isPane]);

  // The file can be edited outside NB Code, so coming back to the window looks at it again.
  useEffect(() => {
    if (isPane) return;
    let asked = 0;
    const load = () => {
      if (Date.now() - asked < 30_000) return;
      asked = Date.now();
      void loadShortcuts().catch(() => {});
    };
    load();
    window.addEventListener("focus", load);
    return () => window.removeEventListener("focus", load);
  }, [isPane]);
}
