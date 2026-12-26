/**
 * Relay WebSocket client and session lifecycle for NorfBay link (`wss://link.norfbay.ai/v1/guest`).
 *
 * Handles live host list updates, 30 s ping / 75 s silence detection, automatic reconnect after
 * sleep or a dropped network, and transparent session restoration for an already-pinned computer
 * without unmounting the running app.
 */
import { installTransportBridge, VirtualWebSocket } from "../daemonTransport";
import type { LinkOnlineHost } from "../web/contracts";
import { defaultLinkRelayUrl, isSessionExpired, type LinkAuthSession } from "./auth";
import { asBuffer, concatBytes, hexToBytes } from "./bytes";
import { GuestHandshake, LinkHandshakeError, type GuestHandshakeResult } from "./crypto";
import { LinkMux } from "./mux";
import { getDefaultLinkKeyStore, type LinkKeyStore } from "./store";

export const LINK_SUBPROTOCOL = "nb-link.1";
export const PING_EVERY_MS = 30_000;
export const SILENCE_TIMEOUT_MS = 75_000;
export const HANDSHAKE_TIMEOUT_MS = 20_000;

export const RELAY_CLOSE_BAD_MESSAGE = 4400;
export const RELAY_CLOSE_TOKEN = 4401;
export const RELAY_CLOSE_ORIGIN = 4403;
export const RELAY_CLOSE_NO_HELLO = 4408;
export const RELAY_CLOSE_REPLACED = 4409;
export const RELAY_CLOSE_TOO_MANY = 4429;
/** How long the relay may take to answer a new connection, and one that may have died while the device slept. */
const CONNECT_LIMIT_MS = 10_000;
const WAKE_LIMIT_MS = 4_000;

const SESSION_HEX = /^[0-9a-f]{32}$/;
const MAX_BACKOFF_MS = 15_000;

export type LinkConnectionState =
  | { phase: "connecting_relay"; hosts: LinkOnlineHost[] }
  | { phase: "hosts"; hosts: LinkOnlineHost[]; error: string | null }
  | { phase: "connecting_host"; hosts: LinkOnlineHost[]; host: LinkOnlineHost }
  | {
      phase: "verify";
      hosts: LinkOnlineHost[];
      host: LinkOnlineHost;
      code: string;
      guestConfirmed: boolean;
      hostAllowed: boolean;
    }
  | { phase: "key_changed"; hosts: LinkOnlineHost[]; host: LinkOnlineHost }
  | { phase: "refused"; hosts: LinkOnlineHost[]; host: LinkOnlineHost; reason: string }
  | {
      phase: "connected";
      hosts: LinkOnlineHost[];
      host: LinkOnlineHost;
      status: "online" | "reconnecting" | "offline";
      notice: string | null;
    }
  /** Agreed with a computer other than the one whose app this page has loaded. */
  | { phase: "other_computer"; host: LinkOnlineHost }
  | { phase: "token_expired"; reason: string };

export interface LinkClientOptions {
  session: LinkAuthSession;
  deviceName: string;
  relayUrl?: string;
  keyStore?: LinkKeyStore;
  WebSocketCtor?: typeof WebSocket;
  /** Remembered host id for this tab so reload/reconnect reopens it directly. */
  initialHostId?: string | null;
  /** True on initial sign-in so a single online computer opens without an extra click. */
  autoOpenSingleHost?: boolean;
  onState: (state: LinkConnectionState) => void;
}

interface ActiveSession {
  host: LinkOnlineHost;
  sessionHex: string;
  sessionBytes: Uint8Array<ArrayBuffer>;
  handshake: GuestHandshake;
  handshakeStage: "await_hello" | "await_finish" | "done";
  handshakeTimer: ReturnType<typeof setTimeout> | null;
  result: GuestHandshakeResult | null;
  mux: LinkMux | null;
  /** Encrypted frames can arrive right behind handshake step 4 while WebCrypto is still finishing. */
  earlyEncryptedPayloads: Uint8Array<ArrayBuffer>[];
  alreadyPinned: boolean;
  guestConfirmed: boolean;
  hostAllowed: boolean;
  pinnedAndLive: boolean;
}

/**
 * Manages the guest relay socket, active encrypted computer session, and installed transport bridge.
 *
 * Once a computer enters `connected`, the transport bridge stays installed across transient network
 * drops so the React app stays mounted while the link reconnects in the background.
 */
/** This browser's saved keys could not be read or written. */
class LinkStorageError extends Error {
  constructor() {
    super("This browser couldn't open its secure key storage. Private windows often don't have any.");
  }
}

export class LinkGuestClient {
  private readonly authSession: LinkAuthSession;
  private readonly deviceName: string;
  private readonly relayUrl: string;
  private readonly keyStore: LinkKeyStore;
  private readonly WebSocketCtor: typeof WebSocket;
  private readonly onState: (state: LinkConnectionState) => void;

  private relayWs: WebSocket | null = null;
  private hosts: LinkOnlineHost[] = [];
  private hostsReceived = false;
  private autoOpenSingleHost: boolean;
  private targetHost: LinkOnlineHost | null = null;
  private targetHostId: string | null;
  private appMountedHost: LinkOnlineHost | null = null;

  private pendingOpenHost: LinkOnlineHost | null = null;
  private active: ActiveSession | null = null;
  private liveMux: LinkMux | null = null;
  /**
   * The computer whose app this page has loaded. Its requests go nowhere else for as long as the page is open: not to
   * another computer, and not to the website, which could read them.
   */
  private bridgedTo: string | null = null;

  private lastHeardAt = 0;
  private reconnectAttempt = 0;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private checkTimer: ReturnType<typeof setInterval> | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private answerTimer: ReturnType<typeof setTimeout> | null = null;
  private reopenTimer: ReturnType<typeof setTimeout> | null = null;
  private reopenAttempt = 0;
  private disposed = false;

  private readonly onOnline = () => this.nudgeReconnect();
  private readonly onVisible = () => {
    if (typeof document === "undefined" || !document.hidden) this.nudgeReconnect();
  };

  constructor(options: LinkClientOptions) {
    this.authSession = options.session;
    this.deviceName = options.deviceName;
    this.relayUrl = (options.relayUrl ?? defaultLinkRelayUrl()).replace(/\/+$/, "");
    this.keyStore = options.keyStore ?? getDefaultLinkKeyStore();
    this.WebSocketCtor = options.WebSocketCtor ?? window.WebSocket;
    this.targetHostId = options.initialHostId ?? null;
    this.autoOpenSingleHost = options.autoOpenSingleHost ?? true;
    this.onState = options.onState;
  }

  start(): void {
    if (this.disposed) return;
    if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
      window.addEventListener("online", this.onOnline);
    }
    if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
      document.addEventListener("visibilitychange", this.onVisible);
    }
    this.connectRelay();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    if (typeof window !== "undefined" && typeof window.removeEventListener === "function") {
      window.removeEventListener("online", this.onOnline);
    }
    if (typeof document !== "undefined" && typeof document.removeEventListener === "function") {
      document.removeEventListener("visibilitychange", this.onVisible);
    }
    this.clearTimers();
    this.tearDownActiveSession(true);
    this.closeRelaySocket();
  }

  /** Connects to a computer from the online list. */
  selectHost(host: LinkOnlineHost): void {
    if (this.disposed) return;
    this.autoOpenSingleHost = false;
    this.targetHost = host;
    this.targetHostId = host.id;
    this.tearDownActiveSession(true);
    this.emit({ phase: "connecting_host", hosts: this.hosts, host });
    this.sendOpenIfReady(host);
  }

  /** User confirmed "The numbers match" during first-time verification. */
  confirmNumbersMatch(): void {
    const active = this.active;
    if (!active || !active.mux || this.disposed) return;
    active.guestConfirmed = true;
    active.mux.confirmGuest();
    if (active.hostAllowed && active.result) {
      void this.finalizeConnection(active);
    } else {
      this.emit({
        phase: "verify",
        hosts: this.hosts,
        host: active.host,
        code: active.result?.code ?? "",
        guestConfirmed: true,
        hostAllowed: false,
      });
    }
  }

  /** Forgets a computer whose key changed and immediately restarts the first-time check. */
  async forgetAndReconnect(host: LinkOnlineHost): Promise<void> {
    if (this.disposed) return;
    await this.keyStore.forgetPinnedHost(host.id);
    if (this.disposed) return;
    this.selectHost(host);
  }

  /** Returns to the live list of computers without signing out. */
  backToHosts(): void {
    if (this.disposed) return;
    this.autoOpenSingleHost = false;
    this.targetHost = null;
    this.targetHostId = null;
    this.appMountedHost = null;
    this.pendingOpenHost = null;
    this.tearDownActiveSession(true);
    this.emit({ phase: "hosts", hosts: this.hosts, error: null });
  }

  private emit(state: LinkConnectionState): void {
    if (!this.disposed) this.onState(state);
  }

  private clearTimers(): void {
    if (this.pingTimer) clearInterval(this.pingTimer);
    if (this.checkTimer) clearInterval(this.checkTimer);
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    if (this.answerTimer) clearTimeout(this.answerTimer);
    if (this.reopenTimer) clearTimeout(this.reopenTimer);
    this.pingTimer = null;
    this.checkTimer = null;
    this.reconnectTimer = null;
    this.answerTimer = null;
    this.reopenTimer = null;
  }

  private closeRelaySocket(): void {
    const ws = this.relayWs;
    this.relayWs = null;
    if (!ws) return;
    ws.onopen = null;
    ws.onmessage = null;
    ws.onerror = null;
    ws.onclose = null;
    try {
      ws.close();
    } catch {
      // Ignore already-closed sockets.
    }
  }

  private expireToken(reason = "Your NorfBay sign-in expired. Sign in again to reconnect."): void {
    if (this.disposed) return;
    this.clearTimers();
    this.tearDownActiveSession(false);
    this.closeRelaySocket();
    this.emit({ phase: "token_expired", reason });
  }

  private connectRelay(): void {
    if (this.disposed) return;
    this.clearTimers();
    this.closeRelaySocket();

    if (isSessionExpired(this.authSession)) {
      this.expireToken();
      return;
    }

    if (this.appMountedHost) {
      this.emit({
        phase: "connected",
        hosts: this.hosts,
        host: this.appMountedHost,
        status: "reconnecting",
        notice: null,
      });
    } else if (!this.hostsReceived) {
      this.emit({ phase: "connecting_relay", hosts: this.hosts });
    }

    const endpoint = `${this.relayUrl}/v1/guest`;
    const ws = new this.WebSocketCtor(endpoint, [LINK_SUBPROTOCOL, `token.${this.authSession.idToken}`]);
    ws.binaryType = "arraybuffer";
    this.relayWs = ws;
    this.lastHeardAt = Date.now();
    this.expectAnswer(CONNECT_LIMIT_MS);

    ws.onopen = () => {
      if (this.relayWs !== ws || this.disposed) return;
      if (ws.protocol && ws.protocol !== LINK_SUBPROTOCOL) {
        ws.close();
        return;
      }
      this.lastHeardAt = Date.now();
      this.startKeepalive(ws);
    };

    ws.onmessage = (event) => {
      if (this.relayWs !== ws || this.disposed) return;
      this.lastHeardAt = Date.now();
      if (this.answerTimer) clearTimeout(this.answerTimer);
      this.answerTimer = null;
      if (typeof event.data === "string") {
        this.handleRelayText(event.data);
      } else if (event.data instanceof ArrayBuffer) {
        this.handleRelayBinary(new Uint8Array(event.data));
      } else if (typeof Blob !== "undefined" && event.data instanceof Blob) {
        void event.data.arrayBuffer().then((buf) => {
          if (this.relayWs === ws && !this.disposed) this.handleRelayBinary(new Uint8Array(buf));
        });
      }
    };

    ws.onerror = () => {
      // Close event handles reconnect or expiry.
    };

    ws.onclose = (event) => {
      if (this.relayWs !== ws || this.disposed) return;
      this.relayWs = null;
      this.clearTimers();
      this.pendingOpenHost = null;
      this.tearDownActiveSession(false);

      if (event.code === RELAY_CLOSE_TOKEN || isSessionExpired(this.authSession)) {
        this.expireToken();
        return;
      }
      if (event.code === RELAY_CLOSE_ORIGIN) {
        this.emit({ phase: "hosts", hosts: [], error: "The NorfBay relay doesn't accept this website." });
        return;
      }
      if (event.code === RELAY_CLOSE_TOO_MANY) {
        this.scheduleReconnect("Too many open connections on this account. Retrying…");
        return;
      }
      this.scheduleReconnect(null);
    };
  }

  private startKeepalive(ws: WebSocket): void {
    this.pingTimer = setInterval(() => {
      if (this.relayWs !== ws || ws.readyState !== 1) return;
      if (isSessionExpired(this.authSession)) {
        this.expireToken();
        return;
      }
      try {
        ws.send("ping");
      } catch {
        // Silence check or close event triggers reconnect.
      }
    }, PING_EVERY_MS);

    this.checkTimer = setInterval(() => {
      if (this.relayWs !== ws || this.disposed) return;
      if (Date.now() - this.lastHeardAt > SILENCE_TIMEOUT_MS) {
        this.closeRelaySocket();
        this.clearTimers();
        this.pendingOpenHost = null;
        this.tearDownActiveSession(false);
        this.scheduleReconnect(null);
      }
    }, 5_000);
  }

  private scheduleReconnect(notice: string | null): void {
    if (this.disposed) return;
    if (isSessionExpired(this.authSession)) {
      this.expireToken();
      return;
    }
    if (this.appMountedHost) {
      this.emit({
        phase: "connected",
        hosts: this.hosts,
        host: this.appMountedHost,
        status: "reconnecting",
        notice,
      });
    } else if (this.hostsReceived && !this.targetHost) {
      this.emit({
        phase: "hosts",
        hosts: this.hosts,
        error: notice ?? "Connection to relay lost. Reconnecting…",
      });
    } else if (this.targetHost) {
      this.emit({ phase: "connecting_host", hosts: this.hosts, host: this.targetHost });
    }
    const delay = Math.min(MAX_BACKOFF_MS, 500 * 2 ** this.reconnectAttempt++);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connectRelay();
    }, delay);
  }

  private nudgeReconnect(): void {
    if (this.disposed) return;
    if (isSessionExpired(this.authSession)) {
      this.expireToken();
      return;
    }
    if (this.relayWs) {
      // After sleep or on another network, a connection that is gone still says that it is open.
      if (this.relayWs.readyState === 1) {
        this.relayWs.send("ping");
        this.expectAnswer(WAKE_LIMIT_MS);
      }
      return;
    }
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.reconnectAttempt = 0;
    this.connectRelay();
  }

  /** Connects again unless the relay says something within this time. */
  private expectAnswer(ms: number): void {
    if (this.answerTimer) clearTimeout(this.answerTimer);
    this.answerTimer = setTimeout(() => {
      this.closeRelaySocket();
      this.clearTimers();
      this.pendingOpenHost = null;
      this.tearDownActiveSession(false);
      this.scheduleReconnect(null);
    }, ms);
  }

  private sendRelayJson(message: object): boolean {
    if (!this.relayWs || this.relayWs.readyState !== 1) return false;
    this.relayWs.send(JSON.stringify(message));
    return true;
  }

  private sendOpenIfReady(host: LinkOnlineHost): void {
    if (!this.relayWs || this.relayWs.readyState !== 1) return;
    this.pendingOpenHost = host;
    this.sendRelayJson({ t: "open", host: host.id });
  }

  private handleRelayText(text: string): void {
    if (text === "pong") return;
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(text) as Record<string, unknown>;
    } catch {
      return;
    }

    if (msg.t === "hosts" && Array.isArray(msg.hosts)) {
      this.hosts = msg.hosts.flatMap((entry) => {
        if (
          entry &&
          typeof entry === "object" &&
          typeof (entry as LinkOnlineHost).id === "string" &&
          typeof (entry as LinkOnlineHost).name === "string"
        ) {
          return [{ id: (entry as LinkOnlineHost).id, name: (entry as LinkOnlineHost).name }];
        }
        return [];
      });
      this.hostsReceived = true;
      this.reconnectAttempt = 0;
      this.onHostsUpdated();
      return;
    }

    if (msg.t === "opened" && typeof msg.session === "string" && typeof msg.host === "string") {
      if (!SESSION_HEX.test(msg.session)) return;
      // Only the computer that was asked for: the relay may not choose another one, and Cancel stays Cancel.
      const host = this.pendingOpenHost?.id === msg.host ? this.pendingOpenHost : null;
      if (!host) {
        this.sendRelayJson({ t: "close", session: msg.session });
        return;
      }
      this.pendingOpenHost = null;
      void this.beginHandshake(host, msg.session);
      return;
    }

    if (msg.t === "close" && typeof msg.session === "string") {
      if (this.active?.sessionHex === msg.session) {
        this.handleActiveSessionEnded();
      }
      return;
    }

    if (msg.t === "error" && typeof msg.code === "string") {
      if (msg.code === "no_host") {
        this.pendingOpenHost = null;
        if (this.appMountedHost) {
          this.emit({
            phase: "connected",
            hosts: this.hosts,
            host: this.appMountedHost,
            status: "offline",
            notice: null,
          });
        } else if (this.targetHost) {
          this.emit({
            phase: "hosts",
            hosts: this.hosts,
            error: `${this.targetHost.name} is offline.`,
          });
          this.targetHost = null;
        }
      } else if (msg.code === "too_many") {
        this.pendingOpenHost = null;
        if (this.appMountedHost) {
          this.waitForMounted("reconnecting", "Too many open sessions on this account. Trying again…");
          return;
        }
        this.emit({
          phase: "hosts",
          hosts: this.hosts,
          error: "Too many open sessions on this account. Close another tab and try again.",
        });
      }
    }
  }

  private onHostsUpdated(): void {
    // Keep target name fresh if the computer renamed itself.
    if (this.targetHost) {
      const updated = this.hosts.find((h) => h.id === this.targetHost!.id);
      if (updated) this.targetHost = updated;
    }
    if (this.appMountedHost) {
      const updated = this.hosts.find((h) => h.id === this.appMountedHost!.id);
      if (updated) this.appMountedHost = updated;
    }

    // If an already-connected app lost its session, reconnect automatically as soon as the host is online.
    if (this.appMountedHost) {
      const online = this.hosts.find((h) => h.id === this.appMountedHost!.id);
      if (!online && !this.active) {
        this.emit({
          phase: "connected",
          hosts: this.hosts,
          host: this.appMountedHost,
          status: "offline",
          notice: null,
        });
        return;
      }
      if (online && !this.active && !this.pendingOpenHost) {
        this.sendOpenIfReady(online);
      } else if (this.active?.pinnedAndLive) {
        this.emit({
          phase: "connected",
          hosts: this.hosts,
          host: this.appMountedHost,
          status: "online",
          notice: null,
        });
      }
      return;
    }

    // Reopen a remembered host from this tab, or auto-open when only one computer is online.
    if (!this.active && !this.pendingOpenHost) {
      if (this.targetHostId) {
        const match = this.hosts.find((h) => h.id === this.targetHostId);
        if (match) {
          this.targetHost = match;
          this.emit({ phase: "connecting_host", hosts: this.hosts, host: match });
          this.sendOpenIfReady(match);
          return;
        }
      }
      if (this.autoOpenSingleHost && this.hosts.length === 1) {
        const only = this.hosts[0];
        this.autoOpenSingleHost = false;
        this.targetHost = only;
        this.targetHostId = only.id;
        this.emit({ phase: "connecting_host", hosts: this.hosts, host: only });
        this.sendOpenIfReady(only);
        return;
      }
      this.emit({ phase: "hosts", hosts: this.hosts, error: null });
    }
  }

  private async beginHandshake(host: LinkOnlineHost, sessionHex: string): Promise<void> {
    this.tearDownActiveSession(true);
    const sessionBytes = hexToBytes(sessionHex);

    let identity;
    let pinned;
    try {
      [identity, pinned] = await Promise.all([this.keyStore.getIdentity(), this.keyStore.getPinnedHost(host.id)]);
    } catch {
      this.sendRelayJson({ t: "close", session: sessionHex });
      if (this.appMountedHost) this.waitForMounted("reconnecting", null);
      else this.emit({ phase: "hosts", hosts: this.hosts, error: new LinkStorageError().message });
      return;
    }
    if (this.disposed) return;

    const handshake = new GuestHandshake({
      session: sessionBytes,
      expectedHostId: host.id,
      identity,
      pinnedHostKey: pinned?.publicKey ?? null,
    });

    const active: ActiveSession = {
      host,
      sessionHex,
      sessionBytes,
      handshake,
      handshakeStage: "await_hello",
      handshakeTimer: null,
      result: null,
      mux: null,
      earlyEncryptedPayloads: [],
      alreadyPinned: pinned !== null,
      guestConfirmed: pinned !== null,
      hostAllowed: false,
      pinnedAndLive: false,
    };
    this.active = active;

    active.handshakeTimer = setTimeout(() => {
      if (this.active !== active || active.handshakeStage === "done") return;
      this.failHandshake(active, new LinkHandshakeError("timeout", `${host.name} didn't finish connecting in time.`));
    }, HANDSHAKE_TIMEOUT_MS);

    try {
      const msg1 = await handshake.start();
      if (this.active !== active || this.disposed) return;
      this.sendRelayBinary(sessionBytes, msg1);
    } catch (error) {
      this.failHandshake(active, error);
    }
  }

  private sendRelayBinary(sessionBytes: Uint8Array, payload: Uint8Array): void {
    if (!this.relayWs || this.relayWs.readyState !== 1) return;
    this.relayWs.send(concatBytes(sessionBytes, payload));
  }

  private handleRelayBinary(data: Uint8Array): void {
    if (data.byteLength < 17) return;
    const active = this.active;
    if (!active) return;

    for (let i = 0; i < 16; i++) {
      if (data[i] !== active.sessionBytes[i]) return;
    }
    const payload = asBuffer(data.subarray(16));

    if (active.handshakeStage === "await_hello") {
      active.handshakeStage = "await_finish";
      void active.handshake
        .handleHostHello(payload)
        .then((msg3) => {
          if (this.active !== active || this.disposed) return;
          this.sendRelayBinary(active.sessionBytes, msg3);
        })
        .catch((error) => this.failHandshake(active, error));
      return;
    }

    if (active.handshakeStage === "await_finish") {
      active.handshakeStage = "done";
      if (active.handshakeTimer) {
        clearTimeout(active.handshakeTimer);
        active.handshakeTimer = null;
      }
      void active.handshake
        .handleHostFinish(payload)
        .then((result) => {
          if (this.active !== active || this.disposed) return;
          this.startMux(active, result);
        })
        .catch((error) => this.failHandshake(active, error));
      return;
    }

    if (active.mux) {
      void active.mux.receiveEncrypted(payload);
    } else {
      active.earlyEncryptedPayloads.push(payload);
    }
  }

  private failHandshake(active: ActiveSession, error: unknown): void {
    if (this.active !== active) return;
    this.tearDownActiveSession(true);

    if (error instanceof LinkHandshakeError && error.code === "pinned_key_changed") {
      this.appMountedHost = null;
      this.emit({ phase: "key_changed", hosts: this.hosts, host: active.host });
      return;
    }

    if (this.appMountedHost) {
      this.waitForMounted("reconnecting", "Couldn't verify the computer. Trying again…");
      return;
    }

    const message =
      error instanceof LinkStorageError || (error instanceof LinkHandshakeError && error.code === "timeout")
        ? error.message
        : `Couldn't verify ${active.host.name}. The connection was closed.`;
    this.targetHost = null;
    this.targetHostId = null;
    this.emit({ phase: "hosts", hosts: this.hosts, error: message });
  }

  private startMux(active: ActiveSession, result: GuestHandshakeResult): void {
    active.result = result;
    active.mux = new LinkMux({
      cipher: result.cipher,
      deviceName: this.deviceName,
      initialHostName: active.host.name,
      alreadyPinned: active.alreadyPinned,
      sendEncryptedPayload: (payload) => {
        if (this.active === active) this.sendRelayBinary(active.sessionBytes, payload);
      },
      onStateChange: (state) => {
        if (this.active !== active || this.disposed) return;
        active.host = { ...active.host, name: state.name || active.host.name };
        active.hostAllowed = state.allowed;

        if (!state.allowed) {
          // A computer that forgot this browser has to be confirmed again. For one met now, this is its
          // first message, and what the person already pressed stands.
          if (active.alreadyPinned) {
            active.alreadyPinned = false;
            active.guestConfirmed = false;
            active.mux?.resetGuestConfirmation();
          }
          this.appMountedHost = null;
          this.emit({
            phase: "verify",
            hosts: this.hosts,
            host: active.host,
            code: result.code,
            guestConfirmed: active.guestConfirmed,
            hostAllowed: false,
          });
          return;
        }

        if (active.alreadyPinned || active.guestConfirmed) {
          void this.finalizeConnection(active);
        } else {
          this.emit({
            phase: "verify",
            hosts: this.hosts,
            host: active.host,
            code: result.code,
            guestConfirmed: false,
            hostAllowed: true,
          });
        }
      },
      onFatalError: () => {
        if (this.active !== active) return;
        this.handleActiveSessionEnded();
      },
    });

    // If this browser hasn't pinned the host yet, show the six-digit check right away while awaiting the host's state.
    if (!active.alreadyPinned) {
      this.emit({
        phase: "verify",
        hosts: this.hosts,
        host: active.host,
        code: result.code,
        guestConfirmed: false,
        hostAllowed: false,
      });
    }

    // Drain any encrypted frames (typically the host's first `state` message) that arrived while step 4 was verifying.
    for (const early of active.earlyEncryptedPayloads.splice(0)) {
      void active.mux.receiveEncrypted(early);
    }
  }

  private async finalizeConnection(active: ActiveSession): Promise<void> {
    if (this.active !== active || !active.result || !active.mux || active.pinnedAndLive) return;
    if (!active.alreadyPinned) {
      try {
        await this.keyStore.pinHost({
          id: active.host.id,
          name: active.host.name,
          publicKey: active.result.hostIdentityKey,
        });
      } catch {
        this.failHandshake(active, new LinkStorageError());
        return;
      }
      if (this.active !== active || this.disposed) return;
      active.alreadyPinned = true;
    }

    if (this.bridgedTo && this.bridgedTo !== active.host.id) {
      // What the app still holds belongs to the computer before, so the page starts over.
      this.emit({ phase: "other_computer", host: active.host });
      return;
    }
    active.pinnedAndLive = true;
    this.reopenAttempt = 0;
    this.liveMux = active.mux;
    const wasAlreadyMounted = this.appMountedHost !== null;
    this.appMountedHost = active.host;
    this.targetHost = active.host;
    this.targetHostId = active.host.id;

    if (!this.bridgedTo) {
      this.bridgedTo = active.host.id;
      installTransportBridge({
        id: `link:${active.host.id}`,
        fetch: (path, input, init) => {
          const mux = this.liveMux;
          if (!mux || !mux.isReady) return Promise.reject(new TypeError("Failed to fetch"));
          return mux.fetch(path, input, init);
        },
        openWebSocket: (url, path, protocols) => {
          const mux = this.liveMux;
          if (!mux || !mux.isReady) return new ClosedLinkWebSocket(url);
          return mux.openWebSocket(url, path, protocols);
        },
      });
    }

    this.emit({
      phase: "connected",
      hosts: this.hosts,
      host: active.host,
      status: "online",
      notice: null,
    });

    // Wake App's event socket immediately after a background reconnect so missed events catch up.
    if (wasAlreadyMounted && typeof window !== "undefined") {
      window.dispatchEvent(new Event("online"));
    }
  }

  private handleActiveSessionEnded(): void {
    const active = this.active;
    if (!active) return;
    const wasPendingVerify = !active.pinnedAndLive && !this.appMountedHost;
    this.tearDownActiveSession(false);

    if (wasPendingVerify) {
      this.targetHost = null;
      this.targetHostId = null;
      this.emit({
        phase: "refused",
        hosts: this.hosts,
        host: active.host,
        reason: `${active.host.name} refused or closed the connection. If you didn't refuse it there, wait a minute and try again.`,
      });
      return;
    }

    if (this.appMountedHost) {
      const stillOnline = this.hosts.some((h) => h.id === this.appMountedHost!.id);
      this.waitForMounted(stillOnline ? "reconnecting" : "offline", null);
    }
  }

  /** Keeps the app on the screen and asks for its computer again, less and less often. */
  private waitForMounted(status: "reconnecting" | "offline", notice: string | null): void {
    this.emit({ phase: "connected", hosts: this.hosts, host: this.appMountedHost!, status, notice });
    if (this.reopenTimer) clearTimeout(this.reopenTimer);
    this.reopenTimer = setTimeout(() => {
      this.reopenTimer = null;
      if (!this.appMountedHost || this.active || this.pendingOpenHost) return;
      const host = this.hosts.find((h) => h.id === this.appMountedHost!.id);
      if (host) this.sendOpenIfReady(host);
    }, Math.min(MAX_BACKOFF_MS, 1_000 * 2 ** this.reopenAttempt++));
  }

  private tearDownActiveSession(notifyRelay: boolean): void {
    const active = this.active;
    if (!active) return;
    this.active = null;
    if (this.liveMux === active.mux) this.liveMux = null;
    if (active.handshakeTimer) {
      clearTimeout(active.handshakeTimer);
      active.handshakeTimer = null;
    }
    if (notifyRelay) {
      this.sendRelayJson({ t: "close", session: active.sessionHex });
    }
    active.mux?.close();
  }
}

/** Returned while the encrypted link is temporarily reconnecting so callers enter their normal retry loop. */
class ClosedLinkWebSocket extends VirtualWebSocket {
  constructor(url: string) {
    super(url);
    queueMicrotask(() => {
      this.emit(new Event("error"));
      this.emit(new CloseEvent("close", { code: 1006, reason: "", wasClean: false }));
    });
  }
  get readyState(): number {
    return this.CLOSED;
  }
  get bufferedAmount(): number {
    return 0;
  }
  get extensions(): string {
    return "";
  }
  get protocol(): string {
    return "";
  }
  send(): void {
    // Already closed.
  }
  close(): void {
    // Already closed.
  }
}
