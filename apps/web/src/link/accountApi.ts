/**
 * Client for the computer's `/api/account` routes and shared helpers for the NorfBay account UI.
 */
import { ApiError, jsonFetch } from "../api";
import { isHostedWebOrigin } from "../daemonTransport";
import { hostWindow, parseDeepLink } from "../deepLinks";
import type { NorfBayAccountState } from "../web/contracts";

export const ACCOUNT_CHANGED = "nb-account-changed";

/** Broadcast locally whenever `/api/events/ws` sends `account_changed` or a setting action completes. */
export const accountChanged = () => window.dispatchEvent(new Event(ACCOUNT_CHANGED));

/** True only when the page is running on the computer that runs `nbd`, never on code.norfbay.ai or Tailscale. */
export function isLocalComputer(): boolean {
  if (isHostedWebOrigin()) return false;
  const { hostname } = window.location;
  return (
    hostname === "127.0.0.1" ||
    hostname === "localhost" ||
    hostname === "[::1]" ||
    hostname === "tauri.localhost" ||
    Boolean((window as Window & { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__)
  );
}

/** True when this window is a split-view iframe inside another NB Code window that already owns dialogs. */
export function isEmbeddedPane(): boolean {
  return parseDeepLink(window.location.search).pane && hostWindow() !== null;
}

/** Describes this browser for the computer's waiting-device prompt, e.g. "iPhone, Safari". */
export function describeThisBrowser({ userAgent } = navigator): string {
  const find = (names: Array<[RegExp, string]>, fallback: string) =>
    names.find(([pattern]) => pattern.test(userAgent))?.[1] ?? fallback;
  const device = find(
    [
      [/iPhone/, "iPhone"],
      [/iPad/, "iPad"],
      [/Android/, "Android"],
      [/Macintosh|Mac OS/, "Mac"],
      [/Windows/, "Windows"],
      [/Linux/, "Linux"],
    ],
    "Browser",
  );
  const browser = find(
    [
      [/Edg/, "Edge"],
      [/Firefox|FxiOS/, "Firefox"],
      [/Chrome|CriOS/, "Chrome"],
      [/Safari/, "Safari"],
    ],
    "Browser",
  );
  return device === browser ? browser : `${device}, ${browser}`;
}

export function isUnsupportedAccountError(error: unknown): boolean {
  return error instanceof ApiError && (error.missingRoute || error.status === 404 || error.status === 405);
}

export const accountApi = {
  get: () => jsonFetch<NorfBayAccountState>("/api/account"),
  startSignIn: () => jsonFetch<{ url: string }>("/api/account/sign-in", { method: "POST" }),
  signOut: () => jsonFetch<unknown>("/api/account/sign-in", { method: "DELETE" }),
  setLink: (on: boolean) =>
    jsonFetch<unknown>("/api/account/link", { method: "PUT", body: JSON.stringify({ on }) }),
  allowDevice: (id: string, code: string) =>
    jsonFetch<unknown>(`/api/account/devices/${encodeURIComponent(id)}/allow`, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  removeDevice: (id: string) =>
    jsonFetch<unknown>(`/api/account/devices/${encodeURIComponent(id)}`, { method: "DELETE" }),
};

/** Validates that a sign-in URL returned by the daemon is HTTPS (or localhost in tests). */
function safeSignInUrl(urlText: string): string {
  const parsed = new URL(urlText);
  const local = parsed.hostname === "127.0.0.1" || parsed.hostname === "localhost";
  if (parsed.protocol !== "https:" && !(local && parsed.protocol === "http:")) {
    throw new Error("Sign-in address is not valid.");
  }
  return parsed.toString();
}

/**
 * Starts computer sign-in and opens the returned NorfBay sign-in URL in the browser.
 * Call directly inside a user click so popup blockers allow the new tab.
 */
export async function openAccountSignIn(): Promise<void> {
  const desktop = Boolean((window as Window & { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__);
  const tab = desktop ? null : window.open("", "_blank");
  try {
    const { url } = await accountApi.startSignIn();
    const safeUrl = safeSignInUrl(url);
    if (desktop) {
      window.open(safeUrl, "_blank");
    } else if (tab) {
      tab.opener = null;
      tab.location.href = safeUrl;
    } else {
      throw new Error("Your browser blocked the sign-in tab. Allow pop-ups for this page and try again.");
    }
  } catch (error) {
    tab?.close();
    throw error;
  }
}
