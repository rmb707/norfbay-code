import { useSyncExternalStore } from "react";
import { jsonFetch } from "../api";
import commands from "./commands.json";

/** A command and the keys it has unless someone changes them. `mod` is ⌘ on a Mac and Ctrl elsewhere. */
export interface Command {
  id: string;
  group: string;
  label: string;
  keys: string[];
}

export const COMMANDS: Command[] = commands;
export const MAC = /Mac|iPhone|iPad/.test(navigator.platform);

const SAVED = "nb-shortcuts";
/** Marks changed keys in a text, so that they are not translated a second time. Nobody sees it. */
const DONE = "\u2060";
const NAMES: Record<string, string> = { "⌘": "Ctrl+", "⌥": "Alt+", "⇧": "Shift+", "↵": "Enter" };
const SIGNS: Record<string, string> = {
  mod: "⌘", cmd: "⌘", ctrl: "⌃", alt: "⌥", shift: "⇧", enter: "↵", space: "Space", tab: "Tab", backspace: "⌫", delete: "Del",
  arrowup: "↑", arrowdown: "↓", arrowleft: "←", arrowright: "→", pageup: "Page up", pagedown: "Page down", home: "Home", end: "End",
};

function saved(): Record<string, string> {
  try {
    return JSON.parse(localStorage.getItem(SAVED) ?? "{}") as Record<string, string>;
  } catch {
    return {};
  }
}

/** What was changed, by command. An empty text means no keys. */
let changed = saved();
const listeners = new Set<() => void>();

function keep(next: Record<string, string>) {
  if (JSON.stringify(next) === JSON.stringify(changed)) return;
  changed = next;
  try {
    localStorage.setItem(SAVED, JSON.stringify(next));
  } catch {
    // Full or blocked storage: they are loaded again after a restart.
  }
  listeners.forEach((tell) => tell());
}

// Split views are documents of their own.
window.addEventListener("storage", (e) => {
  if (e.key !== SAVED) return;
  changed = saved();
  listeners.forEach((tell) => tell());
});

const subscribe = (tell: () => void) => {
  listeners.add(tell);
  return () => void listeners.delete(tell);
};

/** For everything that shows keys: draws again when they change. */
export const useShortcuts = () => useSyncExternalStore(subscribe, () => changed);

export const isChanged = (command: Command) => changed[command.id] !== undefined;
export const keysOf = (command: Command): string[] =>
  isChanged(command) ? [changed[command.id]].filter(Boolean) : command.keys;

/** `mod+shift+k` as ⌘⇧K. */
export const written = (keys: string) =>
  keys.replace(/\+$/, "+plus").split("+").map((part) => (part === "plus" ? "+" : SIGNS[part] ?? part.toUpperCase())).join("");

const named = (text: string) => (MAC ? text : text.replace(/[⌘⌥⇧↵]/g, (sign) => NAMES[sign]));
/** A combination as it is printed on the keys of this computer. */
export const shown = (keys: string) => named(written(keys));

const STANDARD = new Map(COMMANDS.flatMap((command) => command.keys.map((keys): [string, Command] => [written(keys), command])));
const COMBINATION = new RegExp(`( ?)(${DONE}?)([⌘⌥⇧]+(?:[^\\s⌘⌥⇧${DONE}])|\\bF\\d{1,2}\\b)`, "g");

/**
 * Shortcuts are written the Mac way in the code, with their standard keys. This shows the current ones, with the
 * names on the keys of this computer.
 */
export function keysHere(text: string): string {
  const current = text.replace(COMBINATION, (all, space: string, done: string, keys: string) => {
    const command = done ? undefined : STANDARD.get(keys);
    if (!command || !isChanged(command)) return all;
    const [now] = keysOf(command);
    return now ? space + DONE + written(now) : "";
  });
  return named(current);
}

/** The keys a command has now, to show beside it. Empty when it has none. */
export const KEYS = Object.defineProperties({}, Object.fromEntries(COMMANDS.map((command) => [
  command.id,
  {
    get: () => {
      const [keys] = keysOf(command);
      return keys ? named((isChanged(command) ? DONE : "") + written(keys)) : "";
    },
  },
]))) as Record<string, string>;

/** "⌘↵ to queue it, ⌘⇧↵ to give it to an agent", without what has no keys. */
export const keyHints = (...hints: Array<[keys: string, does: string]>) =>
  hints.filter(([keys]) => keys).map((hint) => hint.join(" ")).join(", ");

interface Answer {
  changed: Record<string, string>;
  problems: string[];
  file: string;
}

const take = (answer: Answer) => {
  keep(answer.changed);
  return answer;
};

export const loadShortcuts = () => jsonFetch<Answer>("/api/shortcuts").then(take);
/** `null` gives a command its standard keys back, and an empty text leaves it without any. */
export const changeShortcut = (id: string, keys: string | null, instead: boolean) =>
  jsonFetch<Answer>(`/api/shortcuts/${id}`, { method: "PUT", body: JSON.stringify({ keys, take: instead }) }).then(take);
export const resetShortcuts = () => jsonFetch<Answer>("/api/shortcuts", { method: "DELETE" }).then(take);

/** Which command has a combination now. */
export const userOf = (keys: string, except?: string) =>
  COMMANDS.find((command) => command.id !== except && keysOf(command).includes(keys));

/** Keys whose sign changes with Shift or Option, by their place on the keyboard. */
const PLACES: Record<string, string> = {
  BracketLeft: "[", BracketRight: "]", Backslash: "\\", Slash: "/", Comma: ",", Period: ".", Semicolon: ";", Quote: "'",
  Backquote: "`", Minus: "-", Equal: "=",
};

/** The combination of a key press, or null while only ⌘, Ctrl, Alt or Shift is down. */
export function combinationOf(e: KeyboardEvent): string | null {
  if (["Meta", "Control", "Alt", "Shift", "AltGraph", "CapsLock", "Dead", "Unidentified"].includes(e.key)) return null;
  let key = e.key === " " ? "space" : e.key.toLowerCase();
  if (key.length === 1) {
    const letter = /^Key([A-Z])$/.exec(e.code)?.[1].toLowerCase();
    // Another alphabet, or what Option makes of a letter on a Mac.
    if (letter && !/^[a-z]$/.test(key)) key = letter;
    else if (!letter && (e.shiftKey || e.altKey)) key = /^Digit(\d)$/.exec(e.code)?.[1] ?? PLACES[e.code] ?? key;
  }
  return `${e.metaKey || e.ctrlKey ? "mod+" : ""}${e.altKey ? "alt+" : ""}${e.shiftKey ? "shift+" : ""}${key}`;
}

/** The press of a combination, for code that listens to the standard keys. */
export function press(keys: string, target: EventTarget, repeat = false): boolean {
  const parts = keys.split("+");
  const name = parts.pop()!;
  const shift = parts.includes("shift");
  const place = Object.keys(PLACES).find((code) => PLACES[code] === name);
  const letter = /^[a-z]$/.test(name);
  const mod = parts.includes("mod");
  return target.dispatchEvent(new KeyboardEvent("keydown", {
    key: letter ? (shift ? name.toUpperCase() : name) : name === "enter" ? "Enter" : /^f\d+$/.test(name) ? name.toUpperCase() : name,
    code: letter ? `Key${name.toUpperCase()}` : place ?? "",
    metaKey: mod && MAC,
    ctrlKey: mod && !MAC,
    shiftKey: shift,
    altKey: parts.includes("alt"),
    repeat,
    bubbles: true,
    cancelable: true,
  }));
}
