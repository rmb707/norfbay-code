/**
 * A yes, a no or an answer someone gave. It is kept until NB Code has said what became of it, so that a sleeping phone, a
 * lost network or a restart of NB Code can't lose it. It has a name, under which NB Code takes it once however often it
 * arrives, and NB Code itself takes no second word on a question that was answered elsewhere.
 */
import { useSyncExternalStore } from "react";
import { ApiError, jsonFetch } from "./api";
import { newItemId } from "./composer/draftItems";
import { connectedMachineId, isHostedWebOrigin } from "./daemonTransport";
import { isUnanswered } from "./outbox";

export interface Given {
  once: string;
  path: string;
  body: string;
  at: number;
  /** False when it is sent a single time, see `giveAnswer`. */
  again: boolean;
}

/** The website works with one of several computers, and an answer is for the one that asked. */
const key = () => (isHostedWebOrigin() ? `nb-code-answers:${connectedMachineId()}` : "nb-code-answers");
const PAUSES_MS = [1_000, 3_000, 8_000, 20_000];
const PATIENCE_MS = 20_000;
/** After this an answer is no longer sent, and the person is asked to give it again. */
const TOO_OLD_MS = 60 * 60 * 1000;

/** So much a clock may be set back while an answer is on its way. */
const CLOCK_SLACK_MS = 60 * 1000;

/** Without storage, or without room in it, an answer lasts as long as the page. */
let loose: Given[] | null = null;
const sending = new Map<string, Promise<unknown>>();
const listeners = new Set<() => void>();
let kept: { text: string | null; list: Given[] } = { text: null, list: [] };
let refused = "";

function read(): Given[] {
  if (loose) return loose;
  let text: string | null = null;
  try {
    text = localStorage.getItem(key());
  } catch {
    return kept.list;
  }
  if (text !== kept.text) {
    let list: Given[] = [];
    try {
      list = JSON.parse(text ?? "[]") as Given[];
    } catch {
      // Not ours.
    }
    kept = { text, list };
  }
  return kept.list;
}

const tell = () => listeners.forEach((listener) => listener());

function write(list: Given[]) {
  const text = list.length ? JSON.stringify(list) : null;
  try {
    if (text) localStorage.setItem(key(), text);
    else localStorage.removeItem(key());
    loose = null;
    kept = { text, list };
  } catch {
    loose = list;
  }
  tell();
}

const forget = (one: Given) => write(read().filter((other) => other.once !== one.once));

/**
 * Whether NB Code hasn't taken the answer yet and still can. A sign-in that ran out comes back, and a page that isn't
 * from NB Code is that of a network that wants a sign-in first.
 */
const isStillOut = (err: unknown) => isUnanswered(err) || err instanceof SyntaxError || needsSignIn(err);

/** What `company.rs` says until somebody signed in again. Every other 403 is a no. */
const needsSignIn = (err: unknown) =>
  err instanceof ApiError && err.status === 403 && (err.body as { code?: unknown } | null)?.code === "company_sign_in";

/** The pause before the next try, cut short when the connection or the screen comes back. */
const pause = (ms: number) =>
  new Promise<void>((resolve) => {
    const go = () => {
      window.clearTimeout(timer);
      window.removeEventListener("online", go);
      document.removeEventListener("visibilitychange", go);
      resolve();
    };
    const timer = window.setTimeout(go, ms);
    window.addEventListener("online", go);
    document.addEventListener("visibilitychange", go);
  });

async function send<T>(one: Given): Promise<T> {
  for (let tries = 0; ; tries++) {
    // Only a later answer takes its place. One that another page delivered is sent again, under the same name.
    if (read().some((other) => other.path === one.path && other.once !== one.once)) throw new Error("You answered again before this arrived.");
    // Also before the first try of a page that was closed: an old yes must not run something hours later.
    // With a clock that was set back nobody knows how old it is.
    const age = Date.now() - one.at;
    if (age > TOO_OLD_MS || age < -CLOCK_SLACK_MS) {
      forget(one);
      throw new Error("Your answer didn’t arrive within an hour. Look at the thread and answer again.");
    }
    try {
      const reply = await jsonFetch<T>(`${one.path}?once=${one.once}`, {
        method: "POST",
        body: one.body,
        signal: AbortSignal.timeout(PATIENCE_MS),
      });
      forget(one);
      return reply;
    } catch (err) {
      if (!one.again || !isStillOut(err)) {
        forget(one);
        throw err;
      }
      await pause(PAUSES_MS[Math.min(tries, PAUSES_MS.length - 1)]);
    }
  }
}

function start<T>(one: Given): Promise<T> {
  const run = send<T>(one).finally(() => sending.delete(one.once));
  sending.set(one.once, run);
  return run;
}

/**
 * Gives `body` to `path` and keeps at it until NB Code answers. `again` is false for one that an NB Code without names
 * for answers would take twice.
 */
export function giveAnswer<T>(path: string, body: unknown, again = true): Promise<T> {
  const text = JSON.stringify(body);
  const before = read().find((other) => other.path === path);
  // Tapped twice.
  if (before?.body === text && sending.has(before.once)) return sending.get(before.once) as Promise<T>;
  const one: Given = { once: newItemId(), path, body: text, at: Date.now(), again };
  refused = "";
  write([...read().filter((other) => other.path !== path), one]);
  return start<T>(one);
}

/** Sends what an earlier page of this browser still held, when it was closed or put to sleep. */
export function resumeAnswers() {
  for (const one of read()) {
    if (sending.has(one.once)) continue;
    if (!one.again) {
      forget(one);
      refused = "It may not have arrived before the page was closed. Look at the thread before you answer again.";
      tell();
      continue;
    }
    start(one).catch((err: unknown) => {
      refused = err instanceof Error ? err.message : String(err);
      tell();
    });
  }
}

export function dismissRefusal() {
  refused = "";
  tell();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  window.addEventListener("storage", listener);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", listener);
  };
}

/** When the oldest answer that still waits was given, or 0. */
export const useWaitingSince = () => useSyncExternalStore(subscribe, () => read()[0]?.at ?? 0);
/** Whether an answer that still waits is lost when the page closes, because the browser has no room to keep it. */
export const isUnsaved = () => loose !== null && loose.length > 0;
export const useUnsaved = () => useSyncExternalStore(subscribe, isUnsaved);
export const useRefusal = () => useSyncExternalStore(subscribe, () => refused);
