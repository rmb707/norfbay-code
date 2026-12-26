/**
 * The key with which this browser uses NB Code (`devices.rs` in the daemon). It is kept where only NB Code's own pages
 * can read it, so nothing else gets in with it, also not a page on another port of the same computer.
 *
 * The desktop app and the browsers of agents bring one along. Every other browser asks for its own, see `KeyGate`.
 */
import { hmac } from "@noble/hashes/hmac";
import { sha256 } from "@noble/hashes/sha2";
import { bytesToHex } from "@noble/hashes/utils";

declare global {
  interface Window {
    __nbKey?: string;
  }
}

const KEPT = "nb-key";
/** Sent when the daemon doesn't take the key. */
export const KEY_REFUSED = "nb-key-refused";

/** Split view shows NB Code in frames of itself, and only the window around them brings a key. */
const brought = window.top?.__nbKey;
let kept = "";
try {
  kept = localStorage.getItem(KEPT) ?? "";
} catch {
  // Storage is off. The key lasts as long as the page.
}

export const key = () => brought ?? kept;

export function keepKey(next: string): void {
  kept = next;
  try {
    localStorage.setItem(KEPT, next);
  } catch {
    // As above.
  }
  // For `sw.js`, which can't read the storage of pages.
  if (window.isSecureContext && "caches" in window) void caches.open(KEPT).then((cache) => cache.put("/nb-key", new Response(next)));
}

/** Tells when another tab got a key. */
export function onOtherTab(listener: () => void): () => void {
  const onStorage = (e: StorageEvent) => {
    if (e.key !== KEPT || !e.newValue) return;
    kept = e.newValue;
    listener();
  };
  window.addEventListener("storage", onStorage);
  return () => window.removeEventListener("storage", onStorage);
}

/** From now on, whatever this page asks of its daemon carries the key. */
export function sendKey(): void {
  const plainFetch = window.fetch;
  window.fetch = async (input, init) => {
    const { origin, pathname } = new URL(input instanceof Request ? input.url : input, window.location.href);
    if (!key() || origin !== window.location.origin || !pathname.startsWith("/api/")) return plainFetch(input, init);
    const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
    headers.set("X-NB-Key", key());
    const answer = await plainFetch(input, { ...init, headers });
    if (answer.status === 401) {
      const reason = (await answer.clone().json().catch(() => null)) as { code?: unknown } | null;
      if (reason?.code === "key_required") window.dispatchEvent(new Event(KEY_REFUSED));
    }
    return answer;
  };
}

/** A live connection to the daemon. It can't have headers, but it can name protocols, and the second one is the key. */
export function openSocket(path: string): WebSocket {
  const url = new URL(path, window.location.href);
  url.protocol = url.protocol.replace("http", "ws");
  return new WebSocket(url, key() ? ["nb-code", `nb-key.${key()}`] : undefined);
}

/** The same as `derived` in `access_key.rs`. */
const derived = (secret: string, text: string) => bytesToHex(hmac(sha256, secret, text).subarray(0, 16));

/** The address of a picture or another file, for a place that can't send the key along. It opens that one file only. */
export function keyed(address: string): string {
  if (!key() || !address.startsWith("/api/")) return address;
  // As the browser is going to send it.
  const { pathname, search } = new URL(address, window.location.href);
  const tag = derived(derived(key(), "links"), pathname + search);
  return `${pathname}${search}${search ? "&" : "?"}k=${tag}`;
}
