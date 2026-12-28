/** Tells NB Code about an error of this page, for "Crashes and errors" in Health. It goes to this computer only. */
import { version } from "../../package.json";
import { isHostedWebOrigin } from "../daemonTransport";
import { key } from "../key";

const MOST_A_MINUTE = 20;
const LONGEST = 2000;

/** Part of the app that was replaced by an update. Loading the page again brings the new one. */
export function isChunkLoadError(err: unknown): boolean {
  const msg =
    err instanceof Error
      ? `${err.name} ${err.message}`
      : typeof err === "string"
        ? err
        : "";
  return /Failed to fetch dynamically imported module|Importing a module script failed|ChunkLoadError|error loading dynamically imported module|Expected a JavaScript/i.test(
    msg,
  );
}

/** What a browser says when an answer never came, a request was given up, or a size changed twice in one frame. */
const NO_FAULT = /Failed to fetch|Load failed|NetworkError|^ResizeObserver loop/;

export interface PageError {
  kind: string;
  text: string;
  place: string;
}

/** `null` for what is no error of NB Code. `file` is where the browser saw it, for an error without a stack. */
export function describeError(thrown: unknown, origin: string, file = ""): PageError | null {
  const isError = thrown instanceof Error;
  const text = isError ? thrown.message : typeof thrown === "string" ? thrown : `Something without a text (${typeof thrown})`;
  if (isChunkLoadError(thrown) || NO_FAULT.test(text) || (thrown as Error | null)?.name === "AbortError") return null;
  // Chrome and Safari write the lines of a stack differently, but both have the address in it.
  const addresses = (isError && thrown.stack?.match(/[\w-]+:\/\/[^\s()]+/g)) || [file];
  const place = addresses[0];
  // Extensions run in the page too. An error from elsewhere has no address at all.
  if (!place.startsWith(`${origin}/`)) return null;
  // Cut query and fragment so page addresses never leak thread/project IDs or keys.
  const cleanPlace = place.slice(origin.length + 1).split(/[?#]/, 1)[0];
  // The number is all that tells one error of React from another.
  const react = /^Minified React error #(\d+)/.exec(text);
  return {
    kind: react ? `React error ${react[1]}` : isError ? thrown.name : "Error",
    text: text.slice(0, LONGEST),
    place: cleanPlace,
  };
}

/** Lets so many through in a minute, so that an error in a loop can't keep the page and the daemon busy. */
export function limiter(most: number, now: () => number = Date.now): () => boolean {
  let since = now();
  let count = 0;
  return () => {
    if (now() - since >= 60_000) [since, count] = [now(), 0];
    return ++count <= most;
  };
}

const allows = limiter(MOST_A_MINUTE);

/** Never throws and never waits: whatever goes wrong here would only be reported again. */
export function reportError(thrown: unknown, file?: string): void {
  try {
    const error = describeError(thrown, window.location.origin, file);
    if (!error || !key() || isHostedWebOrigin() || !allows()) return;
    fetch("/api/crashes", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ...error, version }),
      // Someone may reload at once.
      keepalive: true,
    }).catch(() => {});
  } catch {
    // As above.
  }
}

export function reportErrors(): void {
  window.addEventListener("error", (event) => reportError(event.error ?? event.message, event.filename));
  window.addEventListener("unhandledrejection", (event) => reportError(event.reason));
}
