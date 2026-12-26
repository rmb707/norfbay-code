/**
 * OpenID Connect sign-in for the hosted website (`code.norfbay.ai`) using full redirect with
 * PKCE (S256), state and nonce. The verifier and ID token stay strictly in `sessionStorage`
 * and never enter `localStorage` or the address bar.
 */
import { LINK_SESSION_KEY as SESSION_KEY } from "../daemonTransport";
import { decodeText, encodeText, fromBase64Url, randomBytes, toBase64Url } from "./bytes";

export const NORFBAY_ISSUER = "https://auth.norfbay.com";
export const NORFBAY_CLIENT_ID = "405438044854812684";
export const NORFBAY_RELAY_URL = "wss://link.norfbay.ai";
export const CALLBACK_PATH = "/signed-in";
const SCOPE = "openid email profile";

const PENDING_KEY = "nb-link:auth-pending";
/** Someone signed out here, so the next sign-in asks who it is instead of going straight through. */
const SIGNED_OUT_KEY = "nb-link:signed-out";
const PENDING_MAX_AGE_MS = 15 * 60_000;
const CLOCK_SKEW_SECS = 300;
const EXPIRY_MARGIN_MS = 15_000;

export interface LinkAuthSession {
  idToken: string;
  issuer: string;
  sub: string;
  name: string | null;
  email: string | null;
  /** Token expiry as epoch seconds. */
  exp: number;
}

export interface PendingAuthCallback {
  code: string | null;
  state: string | null;
  error: string | null;
}

interface PendingAuth {
  state: string;
  verifier: string;
  nonce: string;
  redirectUri: string;
  issuer: string;
  createdAt: number;
  /** Where the page was, to go back there. */
  returnTo?: string;
}

interface DiscoveryDoc {
  issuer: string;
  authorization_endpoint: string;
  token_endpoint: string;
}

export interface OidcConfig {
  issuer?: string;
  clientId?: string;
  fetchImpl?: typeof fetch;
}

const cleanIssuer = (issuer: string) => issuer.replace(/\/+$/, "");
const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

/** Test-only loopback address from `<meta name="nb-link-...">`, ignored unless it points to this computer. */
function loopbackMeta(name: string, schemes: readonly string[]): string | null {
  if (typeof document === "undefined") return null;
  const raw = document.querySelector(`meta[name="${name}"]`)?.getAttribute("content")?.trim();
  if (!raw) return null;
  try {
    const parsed = new URL(raw);
    return schemes.includes(parsed.protocol) && LOOPBACK_HOSTS.has(parsed.hostname)
      ? raw.replace(/\/+$/, "")
      : null;
  } catch {
    return null;
  }
}

/** Whether the website offers to sign in with NorfBay. Turn it on together with `OFFERED` in the daemon's `account.rs`. */
const LINK_OFFERED: boolean = false;
/** A relay on this computer, which only tests have, is there to be used. */
export const linkOffered = (): boolean => LINK_OFFERED || loopbackMeta("nb-link-relay", ["ws:"]) !== null;

export const defaultLinkIssuer = (): string => loopbackMeta("nb-link-issuer", ["http:"]) ?? NORFBAY_ISSUER;
export const defaultLinkRelayUrl = (): string => loopbackMeta("nb-link-relay", ["ws:"]) ?? NORFBAY_RELAY_URL;

async function pkceChallenge(verifier: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", encodeText(verifier)));
  return toBase64Url(digest);
}

/** Ensures discovered endpoints belong to the issuer itself so a broken response can't divert tokens. */
function sameOriginEndpoint(urlText: unknown, expectedOrigin: string): string {
  if (typeof urlText !== "string") throw new Error("Sign-in configuration is incomplete.");
  const url = new URL(urlText);
  if (url.origin !== expectedOrigin) throw new Error("Sign-in endpoint does not match the issuer.");
  return url.toString();
}

const UNREACHABLE = "Couldn't reach NorfBay sign-in. Check your connection, then try again.";

/** A failed `fetch` only says "Failed to fetch", which everywhere else in the app means the computer. */
async function reachSignIn(fetchImpl: typeof fetch, url: string, init: RequestInit): Promise<Response> {
  try {
    return await fetchImpl(url, init);
  } catch {
    throw new Error(UNREACHABLE);
  }
}

export async function discoverOidc(issuer = defaultLinkIssuer(), fetchImpl: typeof fetch = window.fetch): Promise<DiscoveryDoc> {
  const base = cleanIssuer(issuer);
  const expectedOrigin = new URL(base).origin;
  const response = await reachSignIn(fetchImpl, `${base}/.well-known/openid-configuration`, {
    credentials: "omit",
    referrerPolicy: "no-referrer",
    redirect: "error",
  });
  if (!response.ok) throw new Error(UNREACHABLE);
  const doc = (await response.json().catch(() => null)) as Record<string, unknown> | null;
  if (!doc || typeof doc.issuer !== "string" || cleanIssuer(doc.issuer) !== base) {
    throw new Error("NorfBay sign-in gave an unexpected answer.");
  }
  return {
    issuer: base,
    authorization_endpoint: sameOriginEndpoint(doc.authorization_endpoint, expectedOrigin),
    token_endpoint: sameOriginEndpoint(doc.token_endpoint, expectedOrigin),
  };
}

/** True when this page load is returning from the NorfBay sign-in redirect. */
export function isAuthCallbackPath(pathname = window.location.pathname, search = window.location.search): boolean {
  if (pathname !== CALLBACK_PATH) return false;
  const params = new URLSearchParams(search);
  return params.has("code") || params.has("error") || params.has("state");
}

function readPending(): PendingAuth | null {
  try {
    return JSON.parse(window.sessionStorage.getItem(PENDING_KEY) ?? "null") as PendingAuth | null;
  } catch {
    return null;
  }
}

/**
 * Reads the authorization callback parameters and removes them from the address bar immediately, which goes back to
 * where the page was. `expected` is false for an answer to no question of this tab, such as an old entry of its history.
 */
export function consumeAuthCallback(): (PendingAuthCallback & { expected: boolean }) | null {
  if (!isAuthCallbackPath()) return null;
  const params = new URLSearchParams(window.location.search);
  const state = params.get("state");
  const pending = readPending();
  const expected = !!state && pending?.state === state;
  const back = expected && /^\/(?!\/)/.test(pending.returnTo ?? "") ? pending.returnTo! : "/";
  window.history.replaceState(null, "", back);
  return { code: params.get("code"), state, error: params.get("error"), expected };
}

/** Starts a full-redirect OIDC sign-in with PKCE (S256), state and nonce. */
export async function beginSignIn(config: OidcConfig = {}): Promise<void> {
  const issuer = cleanIssuer(config.issuer ?? defaultLinkIssuer());
  const clientId = config.clientId ?? NORFBAY_CLIENT_ID;
  const discovery = await discoverOidc(issuer, config.fetchImpl);

  const verifier = toBase64Url(randomBytes(32));
  const challenge = await pkceChallenge(verifier);
  const state = toBase64Url(randomBytes(24));
  const nonce = toBase64Url(randomBytes(24));
  const redirectUri = `${window.location.origin}${CALLBACK_PATH}`;

  const pending: PendingAuth = {
    state,
    verifier,
    nonce,
    redirectUri,
    issuer,
    createdAt: Date.now(),
    returnTo: window.location.pathname + window.location.search + window.location.hash,
  };
  window.sessionStorage.setItem(PENDING_KEY, JSON.stringify(pending));

  const target = new URL(discovery.authorization_endpoint);
  target.searchParams.set("response_type", "code");
  target.searchParams.set("client_id", clientId);
  target.searchParams.set("redirect_uri", redirectUri);
  target.searchParams.set("scope", SCOPE);
  target.searchParams.set("code_challenge", challenge);
  target.searchParams.set("code_challenge_method", "S256");
  target.searchParams.set("state", state);
  target.searchParams.set("nonce", nonce);
  if (window.localStorage.getItem(SIGNED_OUT_KEY)) target.searchParams.set("prompt", "login");

  window.location.assign(target.toString());
}

const JWT_PATTERN = /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/;

/** Validates the ID token claims required by OpenID Connect Core before accepting the session. */
export function parseAndValidateIdToken(
  idToken: string,
  expected: { issuer: string; clientId: string; nonce: string; nowMs?: number },
): LinkAuthSession {
  if (!JWT_PATTERN.test(idToken)) throw new Error("Sign-in token is not valid.");
  const parts = idToken.split(".");
  let payload: Record<string, unknown>;
  try {
    payload = JSON.parse(decodeText(fromBase64Url(parts[1]))) as Record<string, unknown>;
  } catch {
    throw new Error("Sign-in token could not be read.");
  }

  const nowSecs = Math.floor((expected.nowMs ?? Date.now()) / 1000);
  const issuer = cleanIssuer(expected.issuer);
  if (typeof payload.iss !== "string" || cleanIssuer(payload.iss) !== issuer) {
    throw new Error("Sign-in token came from the wrong issuer.");
  }
  const aud = payload.aud;
  const audList = typeof aud === "string" ? [aud] : Array.isArray(aud) && aud.every((a) => typeof a === "string") ? aud : [];
  if (!audList.includes(expected.clientId)) {
    throw new Error("Sign-in token was not issued for NB Code.");
  }
  if (payload.azp !== undefined && payload.azp !== expected.clientId) {
    throw new Error("Sign-in token was authorized for another client.");
  }
  if (audList.length > 1 && payload.azp !== expected.clientId) {
    throw new Error("Sign-in token is missing its authorized party.");
  }
  if (typeof payload.nonce !== "string" || payload.nonce !== expected.nonce) {
    throw new Error("Sign-in check failed (nonce mismatch). Try again.");
  }
  if (typeof payload.sub !== "string" || !payload.sub) {
    throw new Error("Sign-in token has no account identifier.");
  }
  if (typeof payload.exp !== "number" || payload.exp <= nowSecs) {
    throw new Error("Sign-in token has already expired. Try again.");
  }
  if (typeof payload.iat !== "number" || payload.iat > nowSecs + CLOCK_SKEW_SECS) {
    throw new Error("Sign-in token timestamp is invalid.");
  }

  return {
    idToken,
    issuer,
    sub: payload.sub,
    name: typeof payload.name === "string" && payload.name.trim() ? payload.name.trim() : null,
    email: typeof payload.email === "string" && payload.email.trim() ? payload.email.trim() : null,
    exp: payload.exp,
  };
}

/** Exchanges the one-time authorization code for an ID token and stores it in `sessionStorage` only. */
export async function completeSignIn(
  callback: PendingAuthCallback,
  config: OidcConfig = {},
): Promise<LinkAuthSession> {
  const hadPending = window.sessionStorage.getItem(PENDING_KEY) !== null;
  const pending = readPending();
  window.sessionStorage.removeItem(PENDING_KEY);

  if (callback.error) {
    throw new Error(callback.error === "access_denied" ? "Sign-in was cancelled." : "Sign-in didn't finish. Try again.");
  }
  if (!hadPending) {
    throw new Error("This sign-in session expired or wasn't started in this tab. Try signing in again.");
  }
  if (!pending) throw new Error("Sign-in state couldn't be read. Try signing in again.");
  if (
    !pending.state ||
    !pending.verifier ||
    !pending.nonce ||
    !pending.redirectUri ||
    !pending.issuer ||
    Date.now() - pending.createdAt > PENDING_MAX_AGE_MS
  ) {
    throw new Error("That sign-in took too long. Try signing in again.");
  }
  if (!callback.code || !callback.state || callback.state !== pending.state) {
    throw new Error("Sign-in couldn't be verified. Try signing in again.");
  }

  const clientId = config.clientId ?? NORFBAY_CLIENT_ID;
  const fetchImpl = config.fetchImpl ?? window.fetch;
  const discovery = await discoverOidc(pending.issuer, fetchImpl);

  const form = new URLSearchParams({
    grant_type: "authorization_code",
    client_id: clientId,
    code: callback.code,
    redirect_uri: pending.redirectUri,
    code_verifier: pending.verifier,
  });

  const response = await reachSignIn(fetchImpl, discovery.token_endpoint, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: form.toString(),
    credentials: "omit",
    referrerPolicy: "no-referrer",
    redirect: "error",
  });
  const body = (await response.json().catch(() => null)) as { id_token?: unknown } | null;
  if (!response.ok || typeof body?.id_token !== "string") {
    throw new Error("NorfBay didn't finish signing you in. Try again.");
  }

  const session = parseAndValidateIdToken(body.id_token, {
    issuer: pending.issuer,
    clientId,
    nonce: pending.nonce,
  });
  saveLinkSession(session);
  window.localStorage.removeItem(SIGNED_OUT_KEY);
  return session;
}

export function saveLinkSession(session: LinkAuthSession): void {
  window.sessionStorage.setItem(SESSION_KEY, JSON.stringify(session));
}

export function isSessionExpired(session: Pick<LinkAuthSession, "exp">, nowMs = Date.now()): boolean {
  return session.exp * 1000 <= nowMs + EXPIRY_MARGIN_MS;
}

/** The active NorfBay session in this tab, or null if signed out or expired. */
export function getLinkSession(nowMs = Date.now()): LinkAuthSession | null {
  const raw = window.sessionStorage.getItem(SESSION_KEY);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<LinkAuthSession> | null;
    if (
      !parsed ||
      typeof parsed.idToken !== "string" ||
      !JWT_PATTERN.test(parsed.idToken) ||
      typeof parsed.issuer !== "string" ||
      typeof parsed.sub !== "string" ||
      typeof parsed.exp !== "number"
    ) {
      window.sessionStorage.removeItem(SESSION_KEY);
      return null;
    }
    const session: LinkAuthSession = {
      idToken: parsed.idToken,
      issuer: parsed.issuer,
      sub: parsed.sub,
      name: typeof parsed.name === "string" ? parsed.name : null,
      email: typeof parsed.email === "string" ? parsed.email : null,
      exp: parsed.exp,
    };
    if (isSessionExpired(session, nowMs)) {
      window.sessionStorage.removeItem(SESSION_KEY);
      return null;
    }
    return session;
  } catch {
    window.sessionStorage.removeItem(SESSION_KEY);
    return null;
  }
}

/** Signs this browser out. The next sign-in here asks for the account again. */
export function signOutHere(): void {
  clearLinkSession();
  window.localStorage.setItem(SIGNED_OUT_KEY, "1");
}

export function clearLinkSession(): void {
  window.sessionStorage.removeItem(SESSION_KEY);
  window.sessionStorage.removeItem(PENDING_KEY);
}
