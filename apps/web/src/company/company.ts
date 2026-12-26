import { jsonFetch } from "../api";

export interface SignInSettings {
  issuer: string;
  client_id: string;
  domains: string[];
  groups: string[];
  /** After this long a person signs in again. */
  hours: number;
}

export interface Company {
  name: string;
  /** The IT team sets it with a file, so nothing can be changed here. */
  managed: boolean;
  /** Why that file can't be used. */
  problem: string | null;
  /** Why NB Code can't be used now. */
  closed: string | null;
  /** What went wrong at the last sign-in. */
  failed: string | null;
  sign_in: (SignInSettings & { has_secret: boolean }) | null;
  person: { name: string; email: string; until: string } | null;
  activity: {
    on: boolean;
    keep_days: number;
    send_to: string | null;
    has_token: boolean;
    sending: { sent_at?: string; problem?: string } | null;
  };
}

export interface ActivityEntry {
  id: number;
  at: string;
  kind: "sign_in" | "message" | "turn" | "tool" | "approval" | "change" | "refused";
  what: string;
  detail: string;
  who: string;
  /** The device it came from. Empty is this computer. */
  from: string;
  agent: boolean;
  project: string;
  thread: string;
  ok: boolean;
}

export type NewSignIn = { name: string; sign_in: SignInSettings & { client_secret?: string } };

const send = <T>(method: string, path: string, body?: unknown) =>
  jsonFetch<T>(path, { method, body: body === undefined ? undefined : JSON.stringify(body) });

export const company = {
  about: () => jsonFetch<Company>("/api/company"),
  signOut: () => send<Company>("POST", "/api/company/sign-out"),
  turnOff: () => send<Company>("DELETE", "/api/company/sign-in"),
  setActivity: (settings: { on: boolean; keep_days: number; send_to: string | null; send_token?: string }) =>
    send<Company>("PUT", "/api/company/activity-settings", settings),
  file: () => jsonFetch<{ path: string; file: unknown; leaves_out_secrets: boolean }>("/api/company/file"),
  activity: (wanted: { before?: number; kind: string; q: string }) =>
    jsonFetch<{ rows: ActivityEntry[]; more: boolean }>(
      `/api/company/activity?${new URLSearchParams({ kind: wanted.kind, q: wanted.q, ...(wanted.before && { before: String(wanted.before) }) })}`,
    ),
  check: () => jsonFetch<{ count: number; wrong: number | null }>("/api/company/activity/check"),
};

/** Opens the company's own page to sign in. Call it right in a click, or the browser takes the new tab for an ad. */
export async function openSignIn(settings?: NewSignIn): Promise<void> {
  const desktop = !!window.__TAURI_INTERNALS__;
  const tab = desktop ? null : window.open("", "_blank");
  try {
    const { page } = await send<{ page: string }>("POST", "/api/company/sign-in", { settings, open: desktop });
    if (tab) {
      tab.opener = null;
      tab.location.href = page;
    } else if (!desktop) throw new Error("Your browser blocked the new tab. Allow it for this page and try again.");
  } catch (e) {
    tab?.close();
    throw e;
  }
}
