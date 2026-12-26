import { useSyncExternalStore } from "react";
import { ApiError } from "./api";
import { newItemId } from "./composer/draftItems";
import { connectedMachineId, isHostedWebOrigin } from "./daemonTransport";

/** What a message is sent with. Sent again it says the same, so that NB Code knows it and takes it once. */
export interface Message {
  threadId: string;
  projectId: string;
  /** How it was sent: as a message, into the running reply, or behind it. */
  how: "send" | "steer" | "queue";
  content: string;
  route: { provider_id?: string; model?: string; effort?: string; max_output_tokens?: number | null };
}

export interface Unsent extends Message {
  id: string;
  at: number;
  /** The window that sends it, and until when. Others leave it alone for so long. */
  tab: string;
  until: number;
  /** One try got no answer, so it may have arrived. */
  tried?: boolean;
}

/** One as the thread shows it. */
export interface Waiting extends Unsent {
  sending: boolean;
  /** The browser has no room for it: it is gone when this page closes. */
  unsaved: boolean;
  /** It may have arrived, and this NB Code would take it twice. Only a person sends it again. */
  held: boolean;
}

/** The website works with one of several computers, and a message is for the one it was written to. */
const key = () => (isHostedWebOrigin() ? `nb-code-outbox:${connectedMachineId()}` : "nb-code-outbox");
/** How long to wait before the next try, while messages wait and nothing says that the connection is back. */
const TRIES_AFTER_MS = [3_000, 8_000, 20_000, 60_000];
/** NB Code knows a message again for 14 days. Before that is over, an old one goes back to its writer. */
const TOO_OLD_MS = 10 * 24 * 60 * 60 * 1000;

const NONE: Unsent[] = [];
let kept: { text: string | null; list: Unsent[] } = { text: null, list: NONE };
/** Those the browser had no room for. */
let loose: Unsent[] = NONE;
/** Tried right now by this window. The thread shows a message itself during its first try. */
const trying = new Map<string, () => void>();
const first = new Set<string>();
const listeners = new Set<() => void>();
let changed = 0;
let wake = () => {};
let takesOnce = () => true;

/** The same after a reload, so that this window takes up again what it was sending. */
const tab = () => {
  try {
    // The panes of a split view share the storage, but not their name.
    const pane = window.parent && window.parent !== window ? (window.name ||= newItemId()) : "";
    if (!sessionStorage.getItem("nb-code-tab")) sessionStorage.setItem("nb-code-tab", newItemId());
    return `${sessionStorage.getItem("nb-code-tab") ?? ""}${pane}`;
  } catch {
    return "";
  }
};

function stored(): string | null {
  try {
    return localStorage.getItem(key());
  } catch {
    return null;
  }
}

/** The same list until it changes, also when another window changed it. */
function read(): Unsent[] {
  const text = stored();
  if (text !== kept.text) {
    let list = NONE;
    try {
      list = (JSON.parse(text ?? "[]") as Unsent[]).filter((message) => message.id && message.threadId);
    } catch {
      // Not ours.
    }
    kept = { text, list: [...list, ...loose.filter((one) => !list.some((other) => other.id === one.id))] };
  }
  return kept.list;
}

function tell() {
  changed++;
  for (const listener of listeners) listener();
}

function write(list: Unsent[]) {
  const text = list.length ? JSON.stringify(list) : null;
  try {
    if (text) localStorage.setItem(key(), text);
    else localStorage.removeItem(key());
    loose = NONE;
    kept = { text, list };
  } catch {
    // No room, or no storage: what is there stays as it is, and this page goes on with its own list.
    const there = stored();
    loose = list.filter((message) => !there?.includes(message.id));
    kept = { text: there, list };
  }
  tell();
}

const edit = (id: string, what: Partial<Unsent>) => write(read().map((message) => (message.id === id ? { ...message, ...what } : message)));

const isBusy = (message: Unsent) => trying.has(message.id) || (message.tab !== tab() && message.until > Date.now());

const isHeld = (message: Unsent) => Boolean(message.tried) && !takesOnce();

function subscribe(listener: () => void) {
  const onStorage = (event: StorageEvent) => event.key === key() && tell();
  listeners.add(listener);
  window.addEventListener("storage", onStorage);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", onStorage);
  };
}

/** False when it isn't there any more, or is on its way right now. */
export function dropUnsent(id: string): boolean {
  const list = read();
  const one = list.find((message) => message.id === id);
  if (!one || isBusy(one)) return false;
  write(list.filter((message) => message !== one));
  return true;
}

/**
 * When nothing of this window is on its way to a thread any more. A stop that overtook a message would be undone by it: the
 * message starts the agent again.
 */
export async function arrived(threadId: string): Promise<void> {
  while (read().some((one) => one.threadId === threadId && trying.has(one.id))) {
    await new Promise<void>((resolve) => {
      const end = subscribe(() => {
        end();
        resolve();
      });
    });
    // The next one behind it goes out right after.
    await new Promise((resolve) => setTimeout(resolve));
  }
}

let view: { of: Unsent[]; at: number; list: Waiting[] } = { of: NONE, at: 0, list: [] };

/** What waits, without what the thread shows already because it is sent for the first time. */
export function waiting(): Waiting[] {
  const list = read();
  if (view.of !== list || view.at !== changed) {
    const seen = list.filter((message) => !first.has(message.id) && (message.tab === tab() || message.tried || !isBusy(message)));
    view = { of: list, at: changed, list: seen.map((message) => ({ ...message, sending: isBusy(message), unsaved: loose.includes(message), held: isHeld(message) })) };
  }
  return view.list;
}

export const useUnsent = () => useSyncExternalStore(subscribe, waiting);

/** Nobody knows whether it arrived, or NB Code was not there. Everything else is an answer. */
export function isUnanswered(err: unknown): boolean {
  if (err instanceof ApiError) return [502, 503, 504].includes(err.status);
  return err instanceof TypeError || (err instanceof DOMException && (err.name === "TimeoutError" || err.name === "AbortError"));
}

/** The time a message needs on one bar. */
const usual = (content: string) => 3_000 + content.length / 3;

/** Sends one message, and notes that it may have arrived when no answer comes. */
async function attempt<T>(message: Unsent, send: (once: Once) => Promise<T>): Promise<T> {
  const began = Date.now();
  const control = new AbortController();
  const patience = usual(message.content) + 17_000;
  const timer = window.setTimeout(() => control.abort(new DOMException("No answer", "TimeoutError")), patience);
  trying.set(message.id, () => {
    if (Date.now() - began > usual(message.content)) control.abort();
  });
  const connected = navigator.onLine !== false;
  try {
    edit(message.id, { tab: tab(), until: began + patience + 2_000 });
    const answer = await send({ once: message.id, signal: control.signal });
    trying.delete(message.id);
    dropUnsent(message.id);
    return answer;
  } catch (err) {
    trying.delete(message.id);
    if (isUnanswered(err)) edit(message.id, { until: 0, tried: message.tried || connected });
    else dropUnsent(message.id);
    throw err;
  } finally {
    window.clearTimeout(timer);
    first.delete(message.id);
    tell();
  }
}

/** The name under which NB Code takes a message once, and how long to wait for the answer. */
export interface Once {
  once: string;
  signal: AbortSignal;
}

/**
 * Sends a message now, or behind those of its thread that still wait. It is kept before the first try, so that closing the
 * page can't lose it. Null when it goes out later. Throws when NB Code doesn't take it.
 */
export async function sendOrKeep<T>(message: Message, send: (once: Once) => Promise<T>): Promise<T | null> {
  const behind = read().some((other) => other.threadId === message.threadId);
  const named: Unsent = { ...message, id: newItemId(), at: Date.now(), tab: tab(), until: 0 };
  if (!behind) first.add(named.id);
  write([...read(), named]);
  if (behind) {
    wake();
    return null;
  }
  try {
    return await attempt(named, send);
  } catch (err) {
    if (!isUnanswered(err)) throw err;
    return null;
  } finally {
    wake();
  }
}

/**
 * Sends what waits, one after the other in its order. `send` gives it to NB Code, and `refused` hears of one that NB Code
 * doesn't take. Trying goes on until nothing waits. An older NB Code takes a message twice, which `takes` says: then one
 * that may have arrived waits for a person.
 */
export function startOutbox(
  send: (message: Unsent, once: Once) => Promise<void>,
  refused: (message: Unsent, err: unknown) => void,
  takes: () => boolean = () => true,
) {
  takesOnce = takes;
  /** The held messages a person sends again. */
  const asked = new Set<string>();
  let timer: number | undefined;
  let tries = 0;
  let sending = false;
  let again = false;

  const sendAll = async () => {
    const stuck = new Set<string>();
    const allowed = new Set(asked);
    asked.clear();
    for (let next; (next = read().find((message) => !stuck.has(message.threadId))); ) {
      const message = next;
      if (isBusy(message) || (isHeld(message) && !allowed.has(message.id))) {
        // The others of this thread keep their place behind it.
        stuck.add(message.threadId);
        continue;
      }
      if (Date.now() - message.at > TOO_OLD_MS) {
        if (dropUnsent(message.id)) refused(message, new Error("it waited for more than ten days"));
        continue;
      }
      try {
        await attempt(message, (once) => send(message, once));
        tries = 0;
      } catch (err) {
        if (isUnanswered(err)) {
          stuck.add(message.threadId);
          if (!(err instanceof ApiError)) return;
        } else refused(message, err);
      }
    }
  };
  let stopped = false;
  const flush = async () => {
    window.clearTimeout(timer);
    timer = undefined;
    if (sending || !read().length) return;
    sending = true;
    try {
      // Another window of this browser may be at it.
      const alone = navigator.locks ? navigator.locks.request(key(), { ifAvailable: true }, (lock) => (lock ? sendAll() : undefined)) : sendAll();
      await alone;
    } finally {
      sending = false;
      window.clearTimeout(timer); // A message that was kept meanwhile set one as well.
      timer = undefined;
      if (stopped || !read().length) again = false;
      else if (again) now();
      else timer = window.setTimeout(() => void flush(), TRIES_AFTER_MS[Math.min(tries++, TRIES_AFTER_MS.length - 1)]);
    }
  };
  const now = () => {
    tries = 0;
    again = sending;
    void flush();
  };
  const stop = subscribe(() => {
    if (read().length && timer === undefined) timer = window.setTimeout(() => void flush(), TRIES_AFTER_MS[0]);
  });
  window.addEventListener("online", now);
  wake = now;
  if (read().length) now();
  return {
    /** The connection is back, or someone wants to try, for one thread also what may have arrived there. What still hangs on the old one is sent again: it is taken once. */
    now: (threadId?: string) => {
      for (const one of read()) if (one.threadId === threadId && isHeld(one)) asked.add(one.id);
      for (const hurry of trying.values()) hurry();
      now();
    },
    stop: () => {
      stopped = true;
      stop();
      wake = () => {};
      window.clearTimeout(timer);
      window.removeEventListener("online", now);
    },
  };
}
