const ALLOWED_ALGS = new Set(["RS256", "ES256"] as const);
type AllowedAlg = "RS256" | "ES256";

const MAX_TOKEN_BYTES = 16_384;
const MAX_JWKS_BYTES = 256 * 1024;
const JWKS_FETCH_TIMEOUT_MS = 10_000;
const CLOCK_SKEW_SEC = 60;
const MIN_RSA_MODULUS_BYTES = 256; // 2048 bits

export const JWKS_MAX_AGE_MS = 60 * 60 * 1000; // 1 hour
export const JWKS_UNKNOWN_KID_COOLDOWN_MS = 60 * 1000; // 1 minute
export const JWKS_FAILURE_PAUSE_MS = 10 * 1000;

const BASE64URL_RE = /^[A-Za-z0-9_-]+$/;
const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

export interface VerifiedAccount {
  iss: string;
  sub: string;
  expMs: number;
}

export interface VerifyOptions {
  issuer: string;
  jwksUri?: string;
  clientId: string;
  now?: () => number;
  fetcher?: typeof fetch;
  cache?: JwksCache;
}

interface ImportedJwk {
  kid: string | undefined;
  alg: AllowedAlg;
  key: CryptoKey;
}

/** The sign-in service can't be reached, which says nothing about whether a token is good. */
export class KeysUnavailable extends Error {}

interface CacheEntry {
  jwksUri: string | null;
  keys: ImportedJwk[];
  fetchedAt: number;
  lastAttemptAt: number;
  /** When the last download failed, until one works again. */
  failedAt: number | null;
}

interface RawJwk {
  kty?: unknown;
  kid?: unknown;
  use?: unknown;
  alg?: unknown;
  n?: unknown;
  e?: unknown;
  crv?: unknown;
  x?: unknown;
  y?: unknown;
}

export class JwksCache {
  private readonly entries = new Map<string, CacheEntry>();

  async getKeys(
    issuer: string,
    configuredJwksUri: string | undefined,
    nowMs: number,
    fetcher: typeof fetch,
    forceRefresh: boolean,
  ): Promise<ImportedJwk[] | null> {
    const cacheKey = configuredJwksUri && configuredJwksUri.length > 0 ? configuredJwksUri : issuer;
    let entry = this.entries.get(cacheKey);
    if (!entry) {
      entry = {
        jwksUri: configuredJwksUri && configuredJwksUri.length > 0 ? configuredJwksUri : null,
        keys: [],
        fetchedAt: 0,
        lastAttemptAt: 0,
        failedAt: null,
      };
      this.entries.set(cacheKey, entry);
    }

    const expired = entry.fetchedAt === 0 || nowMs - entry.fetchedAt >= JWKS_MAX_AGE_MS;
    const canRefreshForUnknownKid =
      forceRefresh &&
      (entry.fetchedAt === 0 || nowMs - entry.lastAttemptAt >= JWKS_UNKNOWN_KID_COOLDOWN_MS);

    if (!expired && !canRefreshForUnknownKid) {
      return entry.keys;
    }

    const usable = entry.fetchedAt > 0 && !expired ? entry.keys : null;
    // While the sign-in service has trouble, connections shouldn't each ask it again.
    if (entry.failedAt !== null && nowMs - entry.failedAt < JWKS_FAILURE_PAUSE_MS) return usable;

    // Record the attempt immediately so concurrent or rapid unknown-kid probes cannot bypass the 1-minute cooldown.
    // Each request that comes meanwhile loads the keys itself: on Workers one may not wait for the network of another.
    entry.lastAttemptAt = nowMs;
    try {
      entry.keys = await this.fetchKeys(entry, issuer, fetcher);
      entry.fetchedAt = nowMs;
      entry.failedAt = null;
      return entry.keys;
    } catch {
      entry.failedAt = nowMs;
      return usable;
    }
  }

  private async fetchKeys(
    entry: CacheEntry,
    issuer: string,
    fetcher: typeof fetch,
  ): Promise<ImportedJwk[]> {
    let uri = entry.jwksUri;
    if (!uri) {
      const discoveryUrl = `${issuer.replace(/\/+$/, "")}/.well-known/openid-configuration`;
      const doc = await fetchBoundedJson(discoveryUrl, fetcher);
      if (!isPlainObject(doc) || typeof doc.jwks_uri !== "string" || !isHttpUrl(doc.jwks_uri)) {
        throw new Error("invalid discovery document");
      }
      uri = doc.jwks_uri;
      entry.jwksUri = uri;
    }

    const jwks = await fetchBoundedJson(uri, fetcher);
    if (!isPlainObject(jwks) || !Array.isArray(jwks.keys)) {
      throw new Error("invalid jwks document");
    }

    const imported: ImportedJwk[] = [];
    for (const raw of jwks.keys) {
      const key = await importJwk(raw as RawJwk);
      if (key) imported.push(key);
    }
    return imported;
  }
}

const defaultCache = new JwksCache();

export async function verifyIdToken(
  token: string,
  options: VerifyOptions,
): Promise<VerifiedAccount | null> {
  if (token.length === 0 || token.length > MAX_TOKEN_BYTES) {
    return null;
  }

  const parts = token.split(".");
  if (parts.length !== 3) {
    return null;
  }
  const [headerB64, payloadB64, sigB64] = parts;
  if (!headerB64 || !payloadB64 || !sigB64) {
    return null;
  }

  const headerBytes = decodeBase64Url(headerB64);
  const payloadBytes = decodeBase64Url(payloadB64);
  const sigBytes = decodeBase64Url(sigB64);
  if (!headerBytes || !payloadBytes || !sigBytes || sigBytes.byteLength === 0) {
    return null;
  }

  const header = parseJsonObject(headerBytes);
  if (!header) {
    return null;
  }

  // Only asymmetric RS256 and ES256 are accepted; "none" and HMAC algorithms are always refused.
  if (typeof header.alg !== "string" || !ALLOWED_ALGS.has(header.alg as AllowedAlg)) {
    return null;
  }
  const alg = header.alg as AllowedAlg;

  if (header.crit !== undefined) {
    return null;
  }
  let kid: string | undefined;
  if (header.kid !== undefined) {
    if (typeof header.kid !== "string" || header.kid.length === 0 || header.kid.length > 256) {
      return null;
    }
    kid = header.kid;
  }

  if (alg === "ES256" && sigBytes.byteLength !== 64) {
    return null;
  }

  const payload = parseJsonObject(payloadBytes);
  if (!payload) {
    return null;
  }

  const nowMs = (options.now ?? Date.now)();
  const nowSec = nowMs / 1000;

  // Validate claims before touching JWKS so bogus tokens cannot trigger key fetches.
  const claims = validateClaims(payload, options.issuer, options.clientId, nowSec);
  if (!claims) {
    return null;
  }

  const cache = options.cache ?? defaultCache;
  const fetcher = options.fetcher ?? fetch;
  const signingInput = textEncoder.encode(`${headerB64}.${payloadB64}`);

  const initialKeys = await cache.getKeys(
    options.issuer,
    options.jwksUri,
    nowMs,
    fetcher,
    false,
  );
  if (!initialKeys) {
    throw new KeysUnavailable();
  }

  let candidates = selectKeys(initialKeys, alg, kid);
  if (candidates.length === 0) {
    const refreshed = await cache.getKeys(
      options.issuer,
      options.jwksUri,
      nowMs,
      fetcher,
      true,
    );
    if (!refreshed) {
      return null;
    }
    candidates = selectKeys(refreshed, alg, kid);
  }

  if (candidates.length === 0) {
    return null;
  }

  for (const candidate of candidates) {
    const ok = await verifySignature(candidate.key, alg, sigBytes, signingInput);
    if (ok) {
      return claims;
    }
  }
  return null;
}

export async function accountObjectName(iss: string, sub: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", textEncoder.encode(`${iss}\n${sub}`));
  return bytesToHex(new Uint8Array(digest));
}

function validateClaims(
  payload: Record<string, unknown>,
  expectedIssuer: string,
  clientId: string,
  nowSec: number,
): VerifiedAccount | null {
  if (typeof payload.iss !== "string" || payload.iss !== expectedIssuer) {
    return null;
  }
  if (typeof payload.sub !== "string" || payload.sub.length === 0) {
    return null;
  }

  let audienceOk = false;
  let sharedAudience = false;
  if (typeof payload.aud === "string") {
    audienceOk = payload.aud === clientId;
  } else if (Array.isArray(payload.aud) && payload.aud.length > 0) {
    if (!payload.aud.every((item) => typeof item === "string")) {
      return null;
    }
    audienceOk = payload.aud.includes(clientId);
    sharedAudience = payload.aud.length > 1;
  }
  if (!audienceOk) {
    return null;
  }

  if (payload.azp !== undefined && payload.azp !== null) {
    if (payload.azp !== clientId) {
      return null;
    }
  } else if (sharedAudience) {
    return null;
  }

  if (typeof payload.exp !== "number" || !Number.isFinite(payload.exp)) {
    return null;
  }
  if (nowSec >= payload.exp) {
    return null;
  }

  if (typeof payload.iat !== "number" || !Number.isFinite(payload.iat)) {
    return null;
  }
  if (payload.iat > nowSec + CLOCK_SKEW_SEC || payload.iat > payload.exp) {
    return null;
  }

  if (payload.nbf !== undefined) {
    if (typeof payload.nbf !== "number" || !Number.isFinite(payload.nbf)) {
      return null;
    }
    if (payload.nbf > nowSec + CLOCK_SKEW_SEC) {
      return null;
    }
  }

  return {
    iss: payload.iss,
    sub: payload.sub,
    expMs: Math.floor(payload.exp * 1000),
  };
}

function selectKeys(keys: ImportedJwk[], alg: AllowedAlg, kid: string | undefined): ImportedJwk[] {
  return keys.filter((entry) => {
    if (entry.alg !== alg) return false;
    if (kid !== undefined && entry.kid !== kid) return false;
    return true;
  });
}

async function importJwk(jwk: RawJwk): Promise<ImportedJwk | null> {
  if (!isPlainObject(jwk)) return null;
  if (jwk.use !== undefined && jwk.use !== "sig") return null;

  const kid = typeof jwk.kid === "string" && jwk.kid.length > 0 ? jwk.kid : undefined;

  if (jwk.kty === "RSA") {
    if (jwk.alg !== undefined && jwk.alg !== "RS256") return null;
    if (typeof jwk.n !== "string" || typeof jwk.e !== "string") return null;
    const modBytes = decodeBase64Url(jwk.n);
    if (!modBytes || modBytes.byteLength < MIN_RSA_MODULUS_BYTES) return null;
    try {
      const key = await crypto.subtle.importKey(
        "jwk",
        { kty: "RSA", n: jwk.n, e: jwk.e },
        { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
        false,
        ["verify"],
      );
      return { kid, alg: "RS256", key };
    } catch {
      return null;
    }
  }

  if (jwk.kty === "EC") {
    if (jwk.alg !== undefined && jwk.alg !== "ES256") return null;
    if (jwk.crv !== "P-256" || typeof jwk.x !== "string" || typeof jwk.y !== "string") {
      return null;
    }
    try {
      const key = await crypto.subtle.importKey(
        "jwk",
        { kty: "EC", crv: "P-256", x: jwk.x, y: jwk.y },
        { name: "ECDSA", namedCurve: "P-256" },
        false,
        ["verify"],
      );
      return { kid, alg: "ES256", key };
    } catch {
      return null;
    }
  }

  return null;
}

async function verifySignature(
  key: CryptoKey,
  alg: AllowedAlg,
  sigBytes: Uint8Array,
  signingInput: Uint8Array,
): Promise<boolean> {
  try {
    if (alg === "RS256") {
      return await crypto.subtle.verify(
        { name: "RSASSA-PKCS1-v1_5" },
        key,
        sigBytes,
        signingInput,
      );
    }
    return await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      sigBytes,
      signingInput,
    );
  } catch {
    return false;
  }
}

async function fetchBoundedJson(url: string, fetcher: typeof fetch): Promise<unknown> {
  const res = await fetcher(url, {
    headers: { Accept: "application/json" },
    signal: AbortSignal.timeout(JWKS_FETCH_TIMEOUT_MS),
  });
  if (!res.ok) {
    throw new Error(`http ${res.status}`);
  }
  const body = res.body;
  if (!body) {
    throw new Error("empty body");
  }
  const reader = body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > MAX_JWKS_BYTES) {
        await reader.cancel();
        throw new Error("response too large");
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return JSON.parse(textDecoder.decode(combined));
}

function decodeBase64Url(input: string): Uint8Array | null {
  if (!BASE64URL_RE.test(input) || input.length % 4 === 1) {
    return null;
  }
  const padded = input.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (input.length % 4)) % 4);
  try {
    const raw = atob(padded);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) {
      bytes[i] = raw.charCodeAt(i);
    }
    return bytes;
  } catch {
    return null;
  }
}

function parseJsonObject(bytes: Uint8Array): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(textDecoder.decode(bytes));
    return isPlainObject(value) ? value : null;
  } catch {
    return null;
  }
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isHttpUrl(value: string): boolean {
  try {
    const url = new URL(value);
    return url.protocol === "https:" || url.protocol === "http:";
  } catch {
    return false;
  }
}

function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}
