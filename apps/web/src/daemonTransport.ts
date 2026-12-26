/**
 * Lets the hosted website show the same app as the desktop by sending its `/api/*` calls to one
 * paired computer. On a computer's own address nothing here is installed and calls stay as they are.
 *
 * A pairing token can run commands on that computer, so it travels only in headers, only to the
 * address it was saved with, and never in a URL.
 */
import { ApiError } from "./api";
import type { NBRouterStatus, NBRouterUsageReceipt, NBRouterWalletBridge, SavedMachine } from "./web/contracts";

const TAILSCALE_HOST = /^(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+ts\.net$/;
const LOOPBACK_HOST = /^(?:127\.0\.0\.1|localhost)$/;
const PAIR_TOKEN = /^nb_pair_[0-9a-f]{64}$/;
const MACHINES_KEY = "nb-code-web:machines";
const ACTIVE_MACHINE_KEY = "nb-code-web:active-machine";
const REQUEST_SECONDS = 10 * 60;
/** This tab's NorfBay sign-in. While it is there, the website reaches computers through NorfBay link. */
export const LINK_SESSION_KEY = "nb-link:session";

/** True on a public website. False wherever `nbd` serves the page itself, in the desktop app and in development. */
export function isHostedWebOrigin(): boolean {
  const { protocol, hostname } = window.location;
  const local = hostname === "localhost" || hostname.endsWith(".localhost") || hostname === "[::1]" || /^[\d.]+$/.test(hostname);
  return protocol === "https:" && !local && !hostname.endsWith(".ts.net");
}

/** True where "this computer" is the one NB Code runs on: its folders and its clipboard are those of whoever looks at the page. */
export const isOnThisComputer = () => LOOPBACK_HOST.test(window.location.hostname);

/** The address's origin, or null unless it is a Tailscale HTTPS address or this computer. */
export function validateMachineUrl(url: string): string | null {
  const text = url.trim();
  const authority = /^https?:\/\/([^/?#]+)/i.exec(text)?.[1];
  if (!authority || /[\s\\@%]/.test(authority)) return null;
  try {
    const { protocol, hostname, origin } = new URL(text);
    const allowed = protocol === "https:" ? TAILSCALE_HOST.test(hostname) : LOOPBACK_HOST.test(hostname);
    return allowed ? origin : null;
  } catch {
    return null;
  }
}

export function isPairToken(token: string): boolean {
  return PAIR_TOKEN.test(token);
}

export interface PairingLink {
  url: string;
  pairToken: string;
  /** This browser asked that computer for it, so nobody else sent the link. */
  requested: boolean;
}

/**
 * What was asked of which computer is a cookie. Chrome can show this page from a copy it froze on the way out,
 * and that copy still sees the session storage of back then.
 */
const requestCookie = (state: string, url: string, seconds: number) =>
  `__Host-nb-pairing-${state}=${encodeURIComponent(url)}; Path=/; Secure; SameSite=Strict; Max-Age=${seconds}`;

/** Goes to the computer's own page, where its owner allows this website. It comes back with a pairing link. */
export function requestPairing(machineUrl: string): void {
  const url = validateMachineUrl(machineUrl);
  if (!url) throw new Error("Enter your computer's Tailscale address. It ends in .ts.net");
  const state = crypto.randomUUID();
  document.cookie = requestCookie(state, url, REQUEST_SECONDS);
  window.location.assign(`${url}/#approve-website=${state}`);
}

/** Each request counts once. */
function wasRequested(url: string, state: string | null): boolean {
  if (!state || !STATE.test(state)) return false;
  const asked = document.cookie.split("; ").includes(requestCookie(state, url, 0).split(";")[0]);
  document.cookie = requestCookie(state, "", 0);
  return asked;
}

const STATE = /^[\w-]{16,64}$/;
const APPROVAL = /^#approve-website=([\w-]{16,64})$/;

export function asksForApproval(): boolean {
  return APPROVAL.test(window.location.hash);
}

/** On a computer's own page: the request to allow the website, read once and removed from the address. */
export function consumeApprovalHash(): string | null {
  const state = APPROVAL.exec(window.location.hash)?.[1] ?? null;
  if (state) window.history.replaceState(null, "", window.location.pathname + window.location.search);
  return state;
}

/** Where the computer sends the browser once its owner has allowed the website. */
export function approvedAddress(website: string, token: string, state: string): string {
  return `${website}/#${new URLSearchParams({ connect: window.location.origin, token, state })}`;
}

/** Whether the address bar holds a pairing link, valid or not. */
export function hasPairingHash(): boolean {
  const parts = new URLSearchParams(window.location.hash.slice(1));
  return parts.has("connect") || parts.has("pair");
}

/**
 * Reads `#connect=<url>&token=<token>` or `#pair=<token>&machine=<url>` and removes it from the
 * address bar and this history entry straight away, even when it turns out not to be valid.
 */
export function consumePairingHash(): PairingLink | null {
  if (!hasPairingHash()) return null;
  const parts = new URLSearchParams(window.location.hash.slice(1));
  window.history.replaceState(null, "", window.location.pathname + window.location.search);
  const url = validateMachineUrl(parts.get("connect") ?? parts.get("machine") ?? "");
  const pairToken = parts.get("token") ?? parts.get("pair") ?? "";
  return url && isPairToken(pairToken) ? { url, pairToken, requested: wasRequested(url, parts.get("state")) } : null;
}

/** Saved computers, dropping any whose stored address or token isn't acceptable. */
export function listSavedMachines(): SavedMachine[] {
  let stored: unknown;
  try {
    stored = JSON.parse(window.localStorage.getItem(MACHINES_KEY) ?? "[]");
  } catch {
    return [];
  }
  if (!Array.isArray(stored)) return [];
  return (stored as Array<SavedMachine | null>).filter(
    (machine): machine is SavedMachine =>
      typeof machine?.id === "string" &&
      typeof machine.label === "string" &&
      typeof machine.url === "string" &&
      validateMachineUrl(machine.url) === machine.url &&
      (machine.pairToken === undefined || isPairToken(machine.pairToken)),
  );
}

/** Adds a computer, or updates the one already saved for that address. Opening it directly keeps its pairing. */
export function saveMachine(machine: Omit<SavedMachine, "id">): SavedMachine {
  const url = validateMachineUrl(machine.url);
  if (!url) throw new Error("Enter your computer's Tailscale address. It ends in .ts.net");
  const machines = listSavedMachines();
  const known = machines.find((other) => other.id === url);
  const saved: SavedMachine = { ...known, ...machine, id: url, url, lastConnectedAt: new Date().toISOString() };
  window.localStorage.setItem(MACHINES_KEY, JSON.stringify([saved, ...machines.filter((other) => other.id !== url)]));
  return saved;
}

export function removeSavedMachine(id: string): void {
  if (window.localStorage.getItem(ACTIVE_MACHINE_KEY) === id) setActiveMachine(null);
  window.localStorage.setItem(MACHINES_KEY, JSON.stringify(listSavedMachines().filter((machine) => machine.id !== id)));
}

export function setActiveMachine(id: string | null): void {
  if (id) window.localStorage.setItem(ACTIVE_MACHINE_KEY, id);
  else window.localStorage.removeItem(ACTIVE_MACHINE_KEY);
}

/** The app keeps state about one computer in memory, so changing computers starts it afresh. */
export function showMachine(id: string | null): void {
  setActiveMachine(id);
  if (id) window.sessionStorage.removeItem(LINK_SESSION_KEY);
  window.location.reload();
}

/** The paired computer this website is showing, if any. */
export function getActiveMachine(): SavedMachine | null {
  const id = window.localStorage.getItem(ACTIVE_MACHINE_KEY);
  return listSavedMachines().find((machine) => machine.id === id && machine.pairToken) ?? null;
}

/** These are answered by the website itself, so a Tailscale key never goes to a computer or a pairing token to the website. */
function isWebsiteRoute(path: string): boolean {
  return path === "/api/tailscale/devices";
}

/** The daemon path a request is for, or null when it should go where it was addressed. */
function daemonTarget(url: URL): string | null {
  const here = url.host === window.location.host && ["http:", "https:", "ws:", "wss:"].includes(url.protocol);
  return here && url.pathname.startsWith("/api/") && !isWebsiteRoute(url.pathname) ? url.pathname + url.search : null;
}

let uninstall: (() => void) | null = null;
let connectedTo = "";

/** The computer this page works with until it is loaded again. Another page of the website can choose another one. */
export const connectedMachineId = () => connectedTo;

/** Routes same-origin `/api/*` fetches and WebSockets through a remote computer transport. */
export interface DaemonTransportBridge {
  /** Identifies the connected computer for per-computer browser state such as the outbox. */
  id: string;
  fetch: (path: string, input: RequestInfo | URL, init?: RequestInit) => Promise<Response>;
  openWebSocket: (url: string, path: string, protocols?: string | string[]) => WebSocket;
}

/** Shared installer used by both Tailscale pairing and NorfBay link transports. */
export function installTransportBridge(bridge: DaemonTransportBridge): {
  nativeFetch: typeof window.fetch;
  NativeWebSocket: typeof window.WebSocket;
} {
  uninstallDaemonTransport();
  connectedTo = bridge.id;

  const nativeFetch = window.fetch;
  const NativeWebSocket = window.WebSocket;

  const bridgedFetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const path = daemonTarget(new URL(input instanceof Request ? input.url : input, window.location.href));
    return path ? bridge.fetch(path, input, init) : nativeFetch.call(window, input, init);
  };

  const bridgedWebSocket = new Proxy(NativeWebSocket, {
    construct(native, args: [string | URL, (string | string[])?]) {
      const url = new URL(args[0], window.location.href);
      const path = daemonTarget(url);
      return path ? bridge.openWebSocket(url.href, path, args[1]) : new native(...args);
    },
  });

  const replacedFetch = bridgedFetch as typeof window.fetch;
  window.fetch = replacedFetch;
  window.WebSocket = bridgedWebSocket;
  uninstall = () => {
    if (window.fetch === replacedFetch) window.fetch = nativeFetch;
    if (window.WebSocket === bridgedWebSocket) window.WebSocket = NativeWebSocket;
  };
  return { nativeFetch, NativeWebSocket };
}

/** Sends this page's `/api/*` requests and live connections to a paired computer until uninstalled. */
export function installDaemonTransport(machine: Pick<SavedMachine, "url" | "pairToken"> & { id?: string }, onPairingEnded: () => void = () => undefined): void {
  const base = validateMachineUrl(machine.url);
  const token = machine.pairToken;
  if (!base || !token || !isPairToken(token)) throw new Error("This computer isn't paired with this website.");

  // Capture the real browser APIs before swapping them, via the shared bridge installer.
  let nativeFetch: typeof window.fetch;
  let NativeWebSocket: typeof window.WebSocket;

  const daemonFetch = async (path: string, input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const request = input instanceof Request ? input : null;
    const headers = new Headers(init?.headers ?? request?.headers);
    headers.set("X-NB-Pair-Token", token);
    headers.set("Authorization", `Bearer ${token}`);
    const method = init?.method ?? request?.method ?? "GET";
    const hasBody = request && !init?.body && !/^(GET|HEAD)$/i.test(method);
    const response = await nativeFetch.call(window, base + path, {
      signal: request?.signal,
      cache: request?.cache,
      ...init,
      method,
      headers,
      body: hasBody ? await request.arrayBuffer() : init?.body,
      mode: "cors",
      credentials: "omit",
      referrerPolicy: "no-referrer",
      // A redirect would carry the pairing token header to wherever it points.
      redirect: "error",
    });
    if (response.status === 401) {
      const reason = (await response.clone().json().catch(() => null)) as { code?: unknown } | null;
      if (reason?.code === "pairing_required") onPairingEnded();
    }
    return response;
  };

  /** Browsers can't put headers on a WebSocket, so a ticket that works once takes the token's place. */
  const openSocket = async (path: string, protocols?: string | string[]): Promise<WebSocket> => {
    const target = new URL(path, base);
    const response = await daemonFetch("/api/auth/ws-ticket", "/api/auth/ws-ticket", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path: target.pathname }),
    });
    if (!response.ok) throw new Error(`No connection ticket (HTTP ${response.status})`);
    const { ticket } = (await response.json()) as { ticket: string };
    target.protocol = target.protocol === "https:" ? "wss:" : "ws:";
    target.searchParams.set("ticket", ticket);
    return new NativeWebSocket(target, protocols);
  };

  const natives = installTransportBridge({
    id: machine.id ?? base,
    fetch: daemonFetch,
    openWebSocket: (url, path, protocols) => new TicketedWebSocket(url, () => openSocket(path, protocols)),
  });
  nativeFetch = natives.nativeFetch;
  NativeWebSocket = natives.NativeWebSocket;
}

export function uninstallDaemonTransport(): void {
  uninstall?.();
  uninstall = null;
  connectedTo = "";
}

/** Shared EventTarget + WebSocket surface for virtual sockets (ticketed Tailscale sockets and encrypted link streams). */
export abstract class VirtualWebSocket extends EventTarget implements WebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  readonly CONNECTING = 0;
  readonly OPEN = 1;
  readonly CLOSING = 2;
  readonly CLOSED = 3;
  onopen: WebSocket["onopen"] = null;
  onmessage: WebSocket["onmessage"] = null;
  onerror: WebSocket["onerror"] = null;
  onclose: WebSocket["onclose"] = null;
  private binary: BinaryType = "blob";

  constructor(readonly url: string) {
    super();
  }

  abstract get readyState(): number;
  abstract get bufferedAmount(): number;
  abstract get extensions(): string;
  abstract get protocol(): string;
  abstract send(data: Parameters<WebSocket["send"]>[0]): void;
  abstract close(code?: number, reason?: string): void;

  get binaryType(): BinaryType {
    return this.binary;
  }
  set binaryType(type: BinaryType) {
    if (type !== "blob" && type !== "arraybuffer") return;
    this.binary = type;
    this.onBinaryTypeChange(type);
  }

  protected onBinaryTypeChange(_type: BinaryType): void {
    // Subclasses that wrap a native socket propagate the value there.
  }

  protected validateCloseArgs(code?: number, reason?: string): void {
    if (code !== undefined && code !== 1000 && !(code >= 3000 && code <= 4999)) {
      throw new DOMException("The close code must be either 1000, or between 3000 and 4999.", "InvalidAccessError");
    }
    if (reason !== undefined && new TextEncoder().encode(reason).byteLength > 123) {
      throw new DOMException("The close reason must not be greater than 123 UTF-8 bytes.", "SyntaxError");
    }
  }

  protected emit(event: Event): void {
    const handler = this[`on${event.type}` as "onopen"];
    handler?.call(this, event);
    this.dispatchEvent(event);
  }
}

/** A WebSocket that stays "connecting" while its ticket is fetched. Its `url` never shows the ticket. */
class TicketedWebSocket extends VirtualWebSocket {
  private socket: WebSocket | null = null;
  private ended = false;

  constructor(
    url: string,
    open: () => Promise<WebSocket>,
  ) {
    super(url);
    open().then(
      (socket) => this.adopt(socket),
      () => this.end(1006, "", true),
    );
  }

  get readyState(): number {
    if (this.ended) return this.CLOSED;
    return this.socket?.readyState ?? this.CONNECTING;
  }
  get bufferedAmount(): number {
    return this.socket?.bufferedAmount ?? 0;
  }
  get extensions(): string {
    return this.socket?.extensions ?? "";
  }
  get protocol(): string {
    return this.socket?.protocol ?? "";
  }

  protected override onBinaryTypeChange(type: BinaryType): void {
    if (this.socket) this.socket.binaryType = type;
  }

  send(data: Parameters<WebSocket["send"]>[0]): void {
    if (!this.socket) throw new DOMException("Still in CONNECTING state.", "InvalidStateError");
    this.socket.send(data);
  }

  close(code?: number, reason?: string): void {
    if (this.socket) this.socket.close(code, reason);
    else this.end(1006, "", false);
  }

  private adopt(socket: WebSocket): void {
    if (this.ended) return socket.close();
    this.socket = socket;
    socket.binaryType = this.binaryType;
    socket.onopen = () => this.emit(new Event("open"));
    socket.onmessage = ({ data, origin }) => this.emit(new MessageEvent("message", { data, origin }));
    socket.onerror = () => this.emit(new Event("error"));
    socket.onclose = ({ code, reason, wasClean }) => this.emit(new CloseEvent("close", { code, reason, wasClean }));
  }

  /** Ends a connection that never opened. */
  private end(code: number, reason: string, failed: boolean): void {
    if (this.ended) return;
    this.ended = true;
    queueMicrotask(() => {
      if (failed) this.emit(new Event("error"));
      this.emit(new CloseEvent("close", { code, reason, wasClean: false }));
    });
  }
}

async function daemonRequest<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await window.fetch(`/api/nbrouter/${path}`, {
    method,
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const answer = (await response.json().catch(() => null)) as (T & { error?: unknown }) | null;
  if (response.ok) return answer as T;
  const message = typeof answer?.error === "string" ? answer.error : `NB Code couldn't do that (HTTP ${response.status}).`;
  throw new ApiError(message, response.status, response.status === 405 || message === "API route not found");
}

/** Sent when a wallet is connected or removed, so the app reloads its chat models. */
export const WALLET_CHANGED = "nb-wallet-changed";

/** The private wallet kept in the computer's Keychain. The key itself never comes back to the page. */
export function createDaemonWalletBridge(): NBRouterWalletBridge {
  return {
    mode: "daemon_keychain",
    getStatus: () => daemonRequest<NBRouterStatus>("GET", "status"),
    setRouterUrl: async (routerUrl) => void (await daemonRequest("PUT", "config", { routerUrl })),
    importAccountKey: (accountKey) => daemonRequest<NBRouterStatus>("POST", "accounts/import", { accountKey }),
    revealAccountKey: async () => null,
    disconnectLocalKey: async () => void (await daemonRequest("DELETE", "key")),
    redeemVoucher: (code) => daemonRequest("POST", "vouchers/redeem", { code }),
    listReceipts: async () => (await daemonRequest<{ receipts: NBRouterUsageReceipt[] }>("GET", "receipts")).receipts,
  };
}
