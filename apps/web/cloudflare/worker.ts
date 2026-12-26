/**
 * The public website: the built app, plus the one Tailscale call a browser can't make itself.
 *
 * It keeps nothing. A Tailscale key passes through one request, is never logged,
 * stored or sent back, and errors never repeat what Tailscale or the visitor sent. Prompts, code
 * and pairing tokens don't come here at all: the page talks to the router or to the owner's
 * computer directly. The content policy below keeps it from talking to anyone else, apart from GitHub, where it looks up
 * the public code of the machines that run private models.
 */
import type { DiscoveredTailscaleMachine } from "../src/web/contracts";

interface Env {
  ASSETS: { fetch(request: Request): Promise<Response> };
}

/** An `https:` source doesn't cover `wss:`, so live connections to a computer are listed separately. */
const CONNECT_SOURCES = [
  "'self'",
  "https://router.norfbay.ai",
  "https://api.github.com",
  "https://raw.githubusercontent.com",
  "https://*.ts.net",
  "https://*.ts.net:*",
  "http://127.0.0.1:*",
  "http://localhost:*",
  "wss://*.ts.net",
  "wss://*.ts.net:*",
  "ws://127.0.0.1:*",
  "ws://localhost:*",
  "https://auth.norfbay.com",
  "wss://link.norfbay.ai",
];

const CONTENT_POLICY = [
  "default-src 'self'",
  // WebAssembly from this site only: it checks the machines of private models.
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "media-src 'self' data: blob:",
  "font-src 'self' data:",
  `connect-src ${CONNECT_SOURCES.join(" ")}`,
  "frame-src 'self' blob: data:",
  "worker-src 'self' blob:",
  "object-src 'none'",
  "base-uri 'self'",
  "form-action 'none'",
  "frame-ancestors 'none'",
].join("; ");

/**
 * What a model draws in a reply runs in a frame that has nothing of this website. A computer serves the same page with
 * the same policy (`crates/nb-daemon/src/delivery.rs`), and a frame can only be loaded from here.
 */
export const VISUAL_POLICY = [
  "sandbox allow-scripts",
  "default-src 'none'",
  "script-src 'unsafe-inline' 'unsafe-eval' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://cdn.tailwindcss.com",
  "style-src 'unsafe-inline' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://fonts.googleapis.com",
  "font-src data: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://fonts.gstatic.com",
  "img-src data: blob:",
  "media-src data: blob:",
  "base-uri 'none'",
  "form-action 'none'",
  "frame-ancestors 'self'",
].join("; ");
export const VISUAL_PAGE = `<!doctype html><meta charset="utf-8"><script>
addEventListener("message", ({ data }) => { document.open(); document.write(data); document.close(); }, { once: true });
</script>`;

const SECURITY_HEADERS: Record<string, string> = {
  "Content-Security-Policy": CONTENT_POLICY,
  "X-Frame-Options": "DENY",
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "Permissions-Policy": "camera=(), geolocation=(), microphone=(self)",
  "Strict-Transport-Security": "max-age=31536000",
  "Cross-Origin-Opener-Policy": "same-origin",
};

/** Adds the security headers. A policy the response already carries is kept. */
function secure(response: Response, cacheControl: string): Response {
  const headers = new Headers(response.headers);
  for (const [name, value] of Object.entries(SECURITY_HEADERS)) if (!headers.has(name)) headers.set(name, value);
  headers.set("Cache-Control", cacheControl);
  return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
}

/** A failure whose message is written for the visitor. */
class PlainError extends Error {
  readonly status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

const plainError = (error: unknown): PlainError =>
  error instanceof PlainError ? error : new PlainError("Something went wrong. Try again.", 500);

const TAILSCALE_API = "https://api.tailscale.com/api/v2";
const API_KEY = /^tskey-api-[A-Za-z0-9-]{8,200}$/;
const MAX_BODY_BYTES = 1024;
const TAILSCALE_TIMEOUT_MS = 10_000;
const RECENTLY_SEEN_MS = 5 * 60_000;
const HAS_NO_NB_CODE = /^(?:ios|ipados|android|tvos)$/i;
const TAILSCALE_NAME = /^(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+ts\.net$/;

interface TailscaleDevice {
  id?: string;
  nodeId?: string;
  name?: string;
  hostname?: string;
  os?: string;
  lastSeen?: string;
  connectedToControl?: boolean;
  user?: string;
}

async function askTailscale(path: string, init: RequestInit): Promise<Response> {
  try {
    // A redirect would carry the key elsewhere, so it is refused like any other odd answer.
    return await fetch(TAILSCALE_API + path, { ...init, redirect: "manual", signal: AbortSignal.timeout(TAILSCALE_TIMEOUT_MS) });
  } catch {
    throw new PlainError("Couldn't reach Tailscale. Try again.", 502);
  }
}

/** The tailnet's computers. Phones, tablets and TVs can't run NB Code. */
async function listComputers(accessToken: string): Promise<DiscoveredTailscaleMachine[]> {
  const response = await askTailscale("/tailnet/-/devices", { headers: { Authorization: `Bearer ${accessToken}` } });
  if (response.status === 401) throw new PlainError("Tailscale didn't accept that. The token may have expired or been revoked.", 401);
  if (response.status === 403) throw new PlainError("That token can't list the computers on your Tailscale network.", 403);
  if (response.status === 429) throw new PlainError("Tailscale is busy. Wait a minute, then try again.", 429);
  const answer = response.ok ? ((await response.json().catch(() => null)) as { devices?: TailscaleDevice[] } | null) : null;
  if (!Array.isArray(answer?.devices)) throw new PlainError("Tailscale gave an answer NB Code couldn't read. Try again.", 502);
  return answer.devices.flatMap((device) => toMachine(device) ?? []);
}

function toMachine(device: TailscaleDevice): DiscoveredTailscaleMachine | null {
  const dnsName = (device.name ?? "").toLowerCase().replace(/\.$/, "");
  const os = device.os ?? "";
  if (HAS_NO_NB_CODE.test(os) || !TAILSCALE_NAME.test(dnsName)) return null;
  const online = device.connectedToControl ?? Date.now() - Date.parse(device.lastSeen ?? "") < RECENTLY_SEEN_MS;
  return {
    id: device.nodeId ?? device.id ?? dnsName,
    name: dnsName.split(".")[0],
    hostname: device.hostname ?? dnsName.split(".")[0],
    dnsName,
    url: `https://${dnsName}`,
    os,
    owner: device.user,
    online,
    lastSeen: device.lastSeen,
    nbCodeStatus: online ? "checking" : "unreachable",
  };
}

/** `POST /api/tailscale/devices` with `{apiKey}`. Only this website's own pages may ask. */
async function devicesWithKey(request: Request): Promise<Response> {
  if (request.headers.get("Origin") !== new URL(request.url).origin) throw new PlainError("This request didn't come from NB Code.", 403);
  if (!request.headers.get("Content-Type")?.startsWith("application/json")) throw new PlainError("Send the token as JSON.", 415);
  if (Number(request.headers.get("Content-Length") ?? 0) > MAX_BODY_BYTES) throw new PlainError("That is too long to be a Tailscale token.", 413);
  const text = await request.text();
  let apiKey: unknown;
  try {
    apiKey = text.length <= MAX_BODY_BYTES && (JSON.parse(text) as { apiKey?: unknown } | null)?.apiKey;
  } catch {
    apiKey = null;
  }
  if (typeof apiKey !== "string" || !API_KEY.test(apiKey)) throw new PlainError("A Tailscale API access token starts with tskey-api-", 400);
  return Response.json({ machines: await listComputers(apiKey) });
}

async function answerApi(request: Request, path: string): Promise<Response> {
  switch (`${request.method} ${path}`) {
    case "POST /api/tailscale/devices":
      return devicesWithKey(request);
    case "GET /api/visual":
      return new Response(VISUAL_PAGE, {
        headers: { "Content-Type": "text/html; charset=utf-8", "Content-Security-Policy": VISUAL_POLICY, "X-Frame-Options": "SAMEORIGIN" },
      });
    default:
      // Everything else belongs to a computer. The app's own page is never an answer to an API call.
      throw new PlainError("API route not found", 404);
  }
}

async function answerPage(request: Request, env: Env, path: string): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return secure(new Response("Method not allowed", { status: 405, headers: { Allow: "GET, HEAD" } }), "no-store");
  }
  const response = await env.ASSETS.fetch(request);
  if (!path.startsWith("/assets/")) return secure(response, "no-cache");
  // A file from an older build gets the app's page back. Caching that as a script would break the app for good.
  if (response.headers.get("Content-Type")?.startsWith("text/html")) return secure(new Response("Not found", { status: 404 }), "no-store");
  return secure(response, response.ok ? "public, max-age=31536000, immutable" : "no-store");
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const { pathname } = new URL(request.url);
    if (!pathname.startsWith("/api/")) return answerPage(request, env, pathname);
    try {
      return secure(await answerApi(request, pathname), "no-store");
    } catch (error) {
      const { message, status } = plainError(error);
      return secure(Response.json({ error: message }, { status }), "no-store");
    }
  },
};
