// @ts-ignore Bun provides this module when running tests.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import VECTOR from "../../../../../docs/link-vectors.json";
import worker from "../../../cloudflare/worker";
import { connectedMachineId, LINK_SESSION_KEY, saveMachine, showMachine, uninstallDaemonTransport } from "../../daemonTransport";
import { openEventSocket } from "../../eventSocket";
import {
  ACCOUNT_CHANGED,
  accountApi,
  describeThisBrowser,
  isLocalComputer,
} from "../accountApi";
import {
  beginSignIn,
  completeSignIn,
  consumeAuthCallback,
  signOutHere,
  defaultLinkIssuer,
  defaultLinkRelayUrl,
  getLinkSession,
  NORFBAY_CLIENT_ID,
  NORFBAY_ISSUER,
  NORFBAY_RELAY_URL,
} from "../auth";
import {
  asBuffer,
  bytesToHex,
  concatBytes,
  decodeText,
  encodeText,
  equalBytes,
  hexToBytes,
  toBase64Url,
} from "../bytes";
import {
  computeCommit,
  computeTranscript,
  deriveHostId,
  deriveSessionSecrets,
  formatVerificationCode,
  GuestHandshake,
  HANDSHAKE_COMMIT,
  HANDSHAKE_GUEST_FINISH,
  HANDSHAKE_HOST_FINISH,
  HANDSHAKE_HOST_HELLO,
  LinkCipher,
  LinkHandshakeError,
  sha256,
} from "../crypto";
import {
  CONNECTION_INITIAL_CREDIT,
  decodeCreditBody,
  decodeMuxFrame,
  encodeCreditBody,
  encodeMuxFrame,
  FRAME_CANCEL,
  FRAME_CONTROL,
  FRAME_CREDIT,
  FRAME_HTTP_BODY,
  FRAME_HTTP_END,
  FRAME_HTTP_REQUEST,
  FRAME_HTTP_RESPONSE,
  FRAME_WS_BINARY,
  FRAME_WS_CLOSE,
  FRAME_WS_OPEN,
  FRAME_WS_OPENED,
  FRAME_WS_TEXT,
  LinkMux,
  MAX_CHUNK_BYTES,
  STREAM_INITIAL_CREDIT,
} from "../mux";
import {
  LINK_SUBPROTOCOL,
  LinkGuestClient,
  RELAY_CLOSE_TOKEN,
  type LinkConnectionState,
} from "../relay";
import { generateIdentityKeyPair, MemoryLinkKeyStore, type BrowserIdentity } from "../store";

const SITE = "https://code.norfbay.ai";

const settle = (ms = 10) => new Promise((resolve) => setTimeout(resolve, ms));
/** Waits for something that has to happen, however busy the computer is. `settle` is for what must not happen. */
async function until(happened: () => boolean): Promise<void> {
  for (const end = Date.now() + 10_000; !happened() && Date.now() < end; ) await settle(2);
}
/** Waits for the newest state to have these values. */
async function reaches(states: LinkConnectionState[], wanted: Record<string, unknown>): Promise<void> {
  await until(() => Object.entries(wanted).every(([key, value]) => (states.at(-1) as Record<string, unknown> | undefined)?.[key] === value));
  expect(states.at(-1)).toMatchObject(wanted);
}

async function failure(work: () => unknown): Promise<Error | null> {
  try {
    await work();
    return null;
  } catch (error) {
    return error instanceof Error ? error : new Error(String(error));
  }
}

/** Imports a raw uncompressed P-256 public key + scalar as WebCrypto JWK for vector verification. */
async function importP256FromScalar(
  publicHex: string,
  scalarHex: string,
  alg: "ECDH" | "ECDSA",
): Promise<{ privateKey: CryptoKey; publicKey: CryptoKey; publicRaw: Uint8Array<ArrayBuffer> }> {
  const pub = hexToBytes(publicHex);
  const d = hexToBytes(scalarHex);
  const x = toBase64Url(pub.subarray(1, 33));
  const y = toBase64Url(pub.subarray(33, 65));
  const privateKey = await crypto.subtle.importKey(
    "jwk",
    { kty: "EC", crv: "P-256", x, y, d: toBase64Url(d) },
    { name: alg, namedCurve: "P-256" },
    false,
    alg === "ECDH" ? ["deriveBits"] : ["sign"],
  );
  const publicKey = await crypto.subtle.importKey(
    "raw",
    pub,
    { name: alg, namedCurve: "P-256" },
    true,
    alg === "ECDH" ? [] : ["verify"],
  );
  return { privateKey, publicKey, publicRaw: pub };
}

/** In-memory host speaking the exact docs/link.md handshake + encrypted mux protocol. */
class InMemoryHost {
  readonly identity: BrowserIdentity;
  readonly hostId: string;
  name: string;
  allowedGuestKeys = new Set<string>();
  /** Fault injection knobs for negative tests. */
  sendWrongIdentityKey: Uint8Array<ArrayBuffer> | null = null;
  corruptHostSignature = false;
  ignoreCreditLimit = false;
  autoAllow = false;

  onHttpRequest: (
    req: {
      stream: number;
      method: string;
      path: string;
      headers: [string, string][];
      body: Uint8Array<ArrayBuffer>;
      chunks: Uint8Array<ArrayBuffer>[];
      aborted: boolean;
    },
    host: InMemoryHostSession,
  ) => Promise<void> | void = async (req, session) => {
    await session.sendHttpResponse(req.stream, 200, [["content-type", "application/json"]], encodeText(JSON.stringify({ ok: true, path: req.path })));
  };

  onWsOpen: (
    ws: { stream: number; path: string; protocols: string[] },
    host: InMemoryHostSession,
  ) => Promise<void> | void = async (ws, session) => {
    await session.sendWsOpened(ws.stream, ws.protocols[0] ?? "");
  };

  onWsMessage: (
    msg: { stream: number; kind: number; data: Uint8Array<ArrayBuffer>; text?: string },
    host: InMemoryHostSession,
  ) => Promise<void> | void = async (msg, session) => {
    await session.sendWsMessage(msg.stream, msg.kind, msg.data);
  };

  onWsClose: (
    info: { stream: number; code: number; reason: string },
    host: InMemoryHostSession,
  ) => Promise<void> | void = async (info, session) => {
    await session.sendWsClose(info.stream, info.code, info.reason);
  };

  sessions = new Map<string, InMemoryHostSession>();
  lastSession: InMemoryHostSession | null = null;

  private constructor(identity: BrowserIdentity, hostId: string, name: string) {
    this.identity = identity;
    this.hostId = hostId;
    this.name = name;
  }

  static async create(name = "Mac Studio", identity?: BrowserIdentity): Promise<InMemoryHost> {
    const id = identity ?? (await generateIdentityKeyPair());
    return new InMemoryHost(id, await deriveHostId(id.publicRaw), name);
  }

  openSession(sessionHex: string, sendPayload: (payload: Uint8Array<ArrayBuffer>) => void, closeSession: () => void): InMemoryHostSession {
    const session = new InMemoryHostSession(this, sessionHex, sendPayload, closeSession);
    this.sessions.set(sessionHex, session);
    this.lastSession = session;
    return session;
  }
}

class InMemoryHostSession {
  cipher: LinkCipher | null = null;
  code = "";
  guestIdentityRaw: Uint8Array<ArrayBuffer> | null = null;
  guestAbout: string | null = null;
  allowed = false;
  receivedFrames: Array<{ kind: number; stream: number; body: Uint8Array<ArrayBuffer> }> = [];
  cancelledStreams = new Map<number, string>();
  streamSendCredit = new Map<number, number>();
  connSendCredit = CONNECTION_INITIAL_CREDIT;
  private creditWaiters: Array<() => void> = [];

  private readonly sessionBytes: Uint8Array<ArrayBuffer>;
  private stage: "await_commit" | "await_guest_finish" | "open" | "closed" = "await_commit";
  private commit: Uint8Array<ArrayBuffer> | null = null;
  private ephemeralPriv: CryptoKey | null = null;
  private ephemeralPub: Uint8Array<ArrayBuffer> | null = null;
  private sendQueue: Promise<void> = Promise.resolve();
  private recvQueue: Promise<void> = Promise.resolve();
  private pendingHttpBodies = new Map<number, {
    method: string;
    path: string;
    headers: [string, string][];
    chunks: Uint8Array<ArrayBuffer>[];
    aborted: boolean;
  }>();
  private pendingWsFrags = new Map<number, { kind: number; parts: Uint8Array<ArrayBuffer>[] }>();

  constructor(
    readonly host: InMemoryHost,
    readonly sessionHex: string,
    private readonly sendPayload: (payload: Uint8Array<ArrayBuffer>) => void,
    readonly closeSession: () => void,
  ) {
    this.sessionBytes = hexToBytes(sessionHex);
  }

  receivePayload(payload: Uint8Array): Promise<void> {
    const snap = asBuffer(payload);
    this.recvQueue = this.recvQueue.then(async () => {
      if (this.stage === "closed") return;
      if (this.stage === "await_commit") {
        if (snap.byteLength !== 33 || snap[0] !== HANDSHAKE_COMMIT) {
          this.stage = "closed";
          this.closeSession();
          return;
        }
        this.commit = asBuffer(snap.subarray(1));
        const eph = await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]);
        this.ephemeralPriv = eph.privateKey;
        this.ephemeralPub = new Uint8Array(await crypto.subtle.exportKey("raw", eph.publicKey));
        const hi = this.host.sendWrongIdentityKey ?? this.host.identity.publicRaw;
        this.stage = "await_guest_finish";
        this.sendPayload(concatBytes(new Uint8Array([HANDSHAKE_HOST_HELLO]), this.ephemeralPub, hi));
        return;
      }

      if (this.stage === "await_guest_finish") {
        if (snap.byteLength !== 1 + 65 + 65 + 32 + 64 || snap[0] !== HANDSHAKE_GUEST_FINISH) {
          this.stage = "closed";
          this.closeSession();
          return;
        }
        const ge = asBuffer(snap.subarray(1, 66));
        const gi = asBuffer(snap.subarray(66, 131));
        const r = asBuffer(snap.subarray(131, 163));
        const guestSig = asBuffer(snap.subarray(163, 227));
        const expectedCommit = await computeCommit(ge, gi, r);
        if (!this.commit || !equalBytes(expectedCommit, this.commit)) {
          this.stage = "closed";
          this.closeSession();
          return;
        }
        const hi = this.host.sendWrongIdentityKey ?? this.host.identity.publicRaw;
        const th = await computeTranscript({
          session: this.sessionBytes,
          commit: this.commit,
          hostEphemeral: this.ephemeralPub!,
          hostIdentity: hi,
          guestEphemeral: ge,
          guestIdentity: gi,
          r,
        });
        const giKey = await crypto.subtle.importKey("raw", gi, { name: "ECDSA", namedCurve: "P-256" }, false, ["verify"]);
        const validGuest = await crypto.subtle.verify(
          { name: "ECDSA", hash: "SHA-256" },
          giKey,
          guestSig,
          concatBytes(encodeText("nb-link guest"), th),
        );
        if (!validGuest) {
          this.stage = "closed";
          this.closeSession();
          return;
        }

        const hostSig = new Uint8Array(
          await crypto.subtle.sign(
            { name: "ECDSA", hash: "SHA-256" },
            this.host.identity.privateKey,
            concatBytes(encodeText("nb-link host"), th),
          ),
        );
        if (this.host.corruptHostSignature) hostSig[0] ^= 0xff;

        const geKey = await crypto.subtle.importKey("raw", ge, { name: "ECDH", namedCurve: "P-256" }, false, []);
        const shared = new Uint8Array(await crypto.subtle.deriveBits({ name: "ECDH", public: geKey }, this.ephemeralPriv!, 256));
        const secrets = await deriveSessionSecrets(shared, th);
        this.cipher = new LinkCipher(secrets.keyH2g, secrets.keyG2h);
        this.code = secrets.code;
        this.guestIdentityRaw = gi;
        this.stage = "open";

        this.sendPayload(concatBytes(new Uint8Array([HANDSHAKE_HOST_FINISH]), hostSig));

        const guestKeyHex = bytesToHex(gi);
        this.allowed = this.host.autoAllow || this.host.allowedGuestKeys.has(guestKeyHex);
        await this.sendFrame(
          FRAME_CONTROL,
          0,
          encodeText(JSON.stringify({ t: "state", allowed: this.allowed, name: this.host.name })),
        );
        return;
      }

      if (this.stage === "open" && this.cipher) {
        let plain: Uint8Array<ArrayBuffer>;
        try {
          plain = await this.cipher.decrypt(snap);
        } catch {
          this.stage = "closed";
          this.closeSession();
          return;
        }
        const frame = decodeMuxFrame(plain);
        this.receivedFrames.push(frame);
        await this.handleFrame(frame);
      }
    });
    return this.recvQueue;
  }

  /** Simulates clicking Allow on the computer. */
  async allowNow(): Promise<void> {
    if (this.guestIdentityRaw) this.host.allowedGuestKeys.add(bytesToHex(this.guestIdentityRaw));
    this.allowed = true;
    await this.sendFrame(FRAME_CONTROL, 0, encodeText(JSON.stringify({ t: "state", allowed: true })));
  }

  sendRawEncryptedPayload(payload: Uint8Array<ArrayBuffer>): void {
    this.sendPayload(payload);
  }

  sendFrame(kind: number, stream: number, body: Uint8Array = new Uint8Array(0)): Promise<void> {
    const frame = encodeMuxFrame(kind, stream, body);
    this.sendQueue = this.sendQueue.then(async () => {
      if (this.stage !== "open" || !this.cipher) return;
      const payload = await this.cipher.encrypt(frame);
      this.sendPayload(payload);
    });
    return this.sendQueue;
  }

  private async waitCredit(stream: number, needed: number): Promise<void> {
    if (this.host.ignoreCreditLimit) return;
    while (
      this.stage === "open" &&
      ((this.streamSendCredit.get(stream) ?? STREAM_INITIAL_CREDIT) < needed || this.connSendCredit < needed)
    ) {
      await new Promise<void>((resolve) => this.creditWaiters.push(resolve));
    }
  }

  private chargeCredit(stream: number, bytes: number): void {
    if (this.host.ignoreCreditLimit) return;
    const cur = this.streamSendCredit.get(stream) ?? STREAM_INITIAL_CREDIT;
    this.streamSendCredit.set(stream, cur - bytes);
    this.connSendCredit -= bytes;
  }

  async sendHttpResponse(
    stream: number,
    status: number,
    headers: [string, string][],
    body: Uint8Array | null,
    options?: { chunkSize?: number; onChunkSent?: (offset: number) => void },
  ): Promise<void> {
    this.streamSendCredit.set(stream, STREAM_INITIAL_CREDIT);
    await this.sendFrame(FRAME_HTTP_RESPONSE, stream, encodeText(JSON.stringify({ status, headers })));
    if (body) {
      const step = Math.min(MAX_CHUNK_BYTES, options?.chunkSize ?? MAX_CHUNK_BYTES);
      let offset = 0;
      while (offset < body.byteLength) {
        if (this.cancelledStreams.has(stream) || this.stage !== "open") return;
        const size = Math.min(step, body.byteLength - offset);
        await this.waitCredit(stream, size);
        if (this.cancelledStreams.has(stream) || this.stage !== "open") return;
        this.chargeCredit(stream, size);
        await this.sendFrame(FRAME_HTTP_BODY, stream, body.subarray(offset, offset + size));
        offset += size;
        options?.onChunkSent?.(offset);
      }
    }
    if (!this.cancelledStreams.has(stream)) {
      await this.sendFrame(FRAME_HTTP_END, stream);
    }
  }

  async sendWsOpened(stream: number, protocol = ""): Promise<void> {
    this.streamSendCredit.set(stream, STREAM_INITIAL_CREDIT);
    await this.sendFrame(FRAME_WS_OPENED, stream, encodeText(JSON.stringify({ protocol })));
  }

  async sendWsMessage(stream: number, kind: number, data: Uint8Array): Promise<void> {
    if (data.byteLength === 0) {
      await this.sendFrame(kind, stream, new Uint8Array([0]));
      return;
    }
    let offset = 0;
    while (offset < data.byteLength) {
      const size = Math.min(MAX_CHUNK_BYTES, data.byteLength - offset);
      await this.waitCredit(stream, size);
      this.chargeCredit(stream, size);
      const more = offset + size < data.byteLength ? 1 : 0;
      const body = new Uint8Array(1 + size);
      body[0] = more;
      body.set(data.subarray(offset, offset + size), 1);
      await this.sendFrame(kind, stream, body);
      offset += size;
    }
  }

  async sendWsClose(stream: number, code: number, reason: string): Promise<void> {
    await this.sendFrame(FRAME_WS_CLOSE, stream, encodeText(JSON.stringify({ code, reason })));
  }

  private async handleFrame(frame: { kind: number; stream: number; body: Uint8Array<ArrayBuffer> }): Promise<void> {
    if (frame.stream === 0) {
      if (frame.kind === FRAME_CONTROL) {
        const msg = JSON.parse(decodeText(frame.body)) as { t?: string; name?: string };
        if (msg.t === "about" && typeof msg.name === "string") this.guestAbout = msg.name;
      } else if (frame.kind === FRAME_CREDIT) {
        this.connSendCredit += decodeCreditBody(frame.body);
        const waiters = this.creditWaiters.splice(0);
        for (const w of waiters) w();
      }
      return;
    }

    if (frame.kind === FRAME_CREDIT) {
      const cur = this.streamSendCredit.get(frame.stream) ?? STREAM_INITIAL_CREDIT;
      this.streamSendCredit.set(frame.stream, cur + decodeCreditBody(frame.body));
      const waiters = this.creditWaiters.splice(0);
      for (const w of waiters) w();
      return;
    }

    if (!this.allowed) {
      await this.sendFrame(FRAME_CANCEL, frame.stream, encodeText(JSON.stringify({ why: "not_allowed" })));
      return;
    }

    if (frame.kind === FRAME_HTTP_REQUEST) {
      const msg = JSON.parse(decodeText(frame.body)) as {
        method: string;
        path: string;
        headers: [string, string][];
        body: boolean;
      };
      if (!msg.body) {
        void this.host.onHttpRequest(
          { stream: frame.stream, method: msg.method, path: msg.path, headers: msg.headers, body: new Uint8Array(0), chunks: [], aborted: false },
          this,
        );
      } else {
        this.pendingHttpBodies.set(frame.stream, {
          method: msg.method,
          path: msg.path,
          headers: msg.headers,
          chunks: [],
          aborted: false,
        });
      }
      return;
    }

    if (frame.kind === FRAME_HTTP_BODY) {
      const pending = this.pendingHttpBodies.get(frame.stream);
      if (pending) pending.chunks.push(frame.body);
      // Replenish guest send credit as body chunks arrive.
      await this.sendFrame(FRAME_CREDIT, frame.stream, encodeCreditBody(frame.body.byteLength));
      await this.sendFrame(FRAME_CREDIT, 0, encodeCreditBody(frame.body.byteLength));
      return;
    }

    if (frame.kind === FRAME_HTTP_END) {
      const pending = this.pendingHttpBodies.get(frame.stream);
      if (pending) {
        this.pendingHttpBodies.delete(frame.stream);
        void this.host.onHttpRequest(
          {
            stream: frame.stream,
            method: pending.method,
            path: pending.path,
            headers: pending.headers,
            body: concatBytes(...pending.chunks),
            chunks: pending.chunks,
            aborted: pending.aborted,
          },
          this,
        );
      }
      return;
    }

    if (frame.kind === FRAME_CANCEL) {
      const msg = JSON.parse(decodeText(frame.body)) as { why?: string };
      this.cancelledStreams.set(frame.stream, msg.why ?? "cancelled");
      const pending = this.pendingHttpBodies.get(frame.stream);
      if (pending) pending.aborted = true;
      const waiters = this.creditWaiters.splice(0);
      for (const w of waiters) w();
      return;
    }

    if (frame.kind === FRAME_WS_OPEN) {
      const msg = JSON.parse(decodeText(frame.body)) as { path: string; protocols: string[] };
      void this.host.onWsOpen({ stream: frame.stream, path: msg.path, protocols: msg.protocols ?? [] }, this);
      return;
    }

    if (frame.kind === FRAME_WS_TEXT || frame.kind === FRAME_WS_BINARY) {
      const more = frame.body[0];
      const chunk = asBuffer(frame.body.subarray(1));
      if (chunk.byteLength) {
        await this.sendFrame(FRAME_CREDIT, frame.stream, encodeCreditBody(chunk.byteLength));
        await this.sendFrame(FRAME_CREDIT, 0, encodeCreditBody(chunk.byteLength));
      }
      let acc = this.pendingWsFrags.get(frame.stream);
      if (!acc) {
        acc = { kind: frame.kind, parts: [] };
        this.pendingWsFrags.set(frame.stream, acc);
      }
      acc.parts.push(chunk);
      if (more === 0) {
        this.pendingWsFrags.delete(frame.stream);
        const full = concatBytes(...acc.parts);
        void this.host.onWsMessage(
          { stream: frame.stream, kind: frame.kind, data: full, text: frame.kind === FRAME_WS_TEXT ? decodeText(full) : undefined },
          this,
        );
      }
      return;
    }

    if (frame.kind === FRAME_WS_CLOSE) {
      const msg = JSON.parse(decodeText(frame.body)) as { code?: number; reason?: string };
      void this.host.onWsClose({ stream: frame.stream, code: msg.code ?? 1000, reason: msg.reason ?? "" }, this);
    }
  }
}

/** In-memory relay matching docs/link.md framing, subprotocols and close codes. */
class InMemoryRelay {
  hosts = new Map<string, InMemoryHost>();
  sockets: MockRelayWebSocket[] = [];
  nextSessionSeq = 1;
  rejectWithCloseCode: number | null = null;
  pingsReceived = 0;
  /** What browsers told the relay itself. */
  told: { t: string; host?: string; session?: string }[] = [];
  /** Connections stay open and nothing comes back, as after a phone slept. */
  silent = false;

  register(host: InMemoryHost): void {
    this.hosts.set(host.hostId, host);
    this.broadcastHosts();
  }

  unregister(hostId: string): void {
    this.hosts.delete(hostId);
    this.broadcastHosts();
  }

  broadcastHosts(): void {
    const list = [...this.hosts.values()].map((h) => ({ id: h.hostId, name: h.name }));
    const payload = JSON.stringify({ t: "hosts", hosts: list });
    for (const sock of this.sockets) {
      if (sock.readyState === 1) sock.deliverText(payload);
    }
  }

  createWebSocketCtor(): typeof WebSocket {
    const relay = this;
    return class extends MockRelayWebSocket {
      constructor(url: string | URL, protocols?: string | string[]) {
        super(relay, String(url), protocols);
      }
    } as unknown as typeof WebSocket;
  }
}

class MockRelayWebSocket extends EventTarget {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  readonly CONNECTING = 0;
  readonly OPEN = 1;
  readonly CLOSING = 2;
  readonly CLOSED = 3;

  readyState = 0;
  binaryType: BinaryType = "blob";
  protocol = "";
  extensions = "";
  bufferedAmount = 0;
  onopen: ((e: Event) => void) | null = null;
  onmessage: ((e: MessageEvent) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;
  onclose: ((e: CloseEvent) => void) | null = null;

  readonly offeredProtocols: string[];
  private sessions = new Map<string, InMemoryHostSession>();

  constructor(
    private readonly relay: InMemoryRelay,
    readonly url: string,
    protocols?: string | string[],
  ) {
    super();
    this.offeredProtocols = protocols === undefined ? [] : typeof protocols === "string" ? [protocols] : [...protocols];
    relay.sockets.push(this);

    queueMicrotask(() => {
      if (this.readyState !== 0) return;
      if (relay.rejectWithCloseCode !== null) {
        const code = relay.rejectWithCloseCode;
        this.readyState = 3;
        this.onclose?.(new CloseEvent("close", { code, reason: "", wasClean: false }));
        return;
      }
      this.protocol = LINK_SUBPROTOCOL;
      this.readyState = 1;
      this.onopen?.(new Event("open"));
      const list = [...relay.hosts.values()].map((h) => ({ id: h.hostId, name: h.name }));
      this.deliverText(JSON.stringify({ t: "hosts", hosts: list }));
    });
  }

  deliverText(text: string): void {
    if (this.readyState !== 1 || this.relay.silent) return;
    this.onmessage?.(new MessageEvent("message", { data: text }));
  }

  deliverBinary(bytes: Uint8Array<ArrayBuffer>): void {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent("message", { data: bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) }));
  }

  drop(code = 1006): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.sessions.clear();
    this.onclose?.(new CloseEvent("close", { code, reason: "", wasClean: code === 1000 }));
  }

  send(data: string | Uint8Array | ArrayBuffer): void {
    if (this.readyState !== 1) return;
    if (typeof data === "string") {
      if (data === "ping") {
        this.relay.pingsReceived++;
        this.deliverText("pong");
        return;
      }
      const msg = JSON.parse(data) as { t: string; host?: string; session?: string };
      this.relay.told.push(msg);
      if (msg.t === "open" && msg.host) {
        const host = this.relay.hosts.get(msg.host);
        if (!host) {
          this.deliverText(JSON.stringify({ t: "error", code: "no_host" }));
          return;
        }
        const sessionHex = String(this.relay.nextSessionSeq++).padStart(32, "0");
        const sessionBytes = hexToBytes(sessionHex);
        const session = host.openSession(
          sessionHex,
          (payload) => this.deliverBinary(concatBytes(sessionBytes, payload)),
          () => {
            this.sessions.delete(sessionHex);
            this.deliverText(JSON.stringify({ t: "close", session: sessionHex }));
          },
        );
        this.sessions.set(sessionHex, session);
        this.deliverText(JSON.stringify({ t: "opened", session: sessionHex, host: host.hostId }));
      } else if (msg.t === "close" && msg.session) {
        this.sessions.delete(msg.session);
      }
      return;
    }

    const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    if (bytes.byteLength < 17) return;
    const sessionHex = bytesToHex(bytes.subarray(0, 16));
    const session = this.sessions.get(sessionHex);
    if (!session) return; // It ended while this was on its way.
    void session.receivePayload(bytes.subarray(16));
  }

  close(code = 1000, reason = ""): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.sessions.clear();
    this.onclose?.(new CloseEvent("close", { code, reason, wasClean: true }));
  }
}

function makeFakeJwt(claims: Record<string, unknown>): string {
  const head = toBase64Url(encodeText(JSON.stringify({ alg: "RS256", kid: "k1" })));
  const body = toBase64Url(encodeText(JSON.stringify(claims)));
  return `${head}.${body}.fake_signature_bytes`;
}

function makeAuthSession(overrides?: Partial<{ exp: number; sub: string }>) {
  const now = Math.floor(Date.now() / 1000);
  const exp = overrides?.exp ?? now + 3600;
  const sub = overrides?.sub ?? "user-1";
  const idToken = makeFakeJwt({ iss: NORFBAY_ISSUER, aud: NORFBAY_CLIENT_ID, sub, exp, iat: now });
  return { idToken, issuer: NORFBAY_ISSUER, sub, name: "Sam", email: "sam@example.com", exp };
}

/** Browser globals harness for tests running under Bun. */
let replacedUrls: string[];
let assignedUrls: string[];
let localStorageMap: Map<string, string>;
let sessionStorageMap: Map<string, string>;
/** What reached the website instead of the computer. */
let askedWebsite: string[];
const realFetch = globalThis.fetch;
const realWebSocket = globalThis.WebSocket;

function visit(url: string) {
  const u = new URL(url);
  const location = {
    origin: u.origin,
    protocol: u.protocol,
    host: u.host,
    hostname: u.hostname,
    pathname: u.pathname,
    search: u.search,
    hash: u.hash,
    href: u.href,
    assign: (next: string) => {
      assignedUrls.push(next);
    },
    reload: () => {},
  };
  const history = {
    replaceState: (_s: unknown, _t: string, next: string) => {
      replacedUrls.push(next);
      const resolved = new URL(next, u.origin);
      location.pathname = resolved.pathname;
      location.search = resolved.search;
      location.hash = resolved.hash;
      location.href = resolved.href;
    },
  };
  Object.assign(globalThis, { location, history });
}

// Other test files leave a `document` behind that can do only what they need.
let leftDocument: PropertyDescriptor | undefined;

beforeEach(() => {
  leftDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  Reflect.deleteProperty(globalThis, "document");
  replacedUrls = [];
  assignedUrls = [];
  localStorageMap = new Map();
  sessionStorageMap = new Map();
  const makeStorage = (map: Map<string, string>) => ({
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
    clear: () => void map.clear(),
  });
  Object.defineProperty(globalThis, "localStorage", { value: makeStorage(localStorageMap), configurable: true });
  Object.defineProperty(globalThis, "sessionStorage", { value: makeStorage(sessionStorageMap), configurable: true });
  askedWebsite = [];
  const website = async (input: RequestInfo | URL) => {
    askedWebsite.push(String(input instanceof Request ? input.url : input));
    return new Response("the website", { status: 404 });
  };
  Object.assign(globalThis, { window: globalThis, fetch: website });
  visit(`${SITE}/`);
});

afterEach(() => {
  uninstallDaemonTransport();
  Object.assign(globalThis, { fetch: realFetch, WebSocket: realWebSocket });
  if (leftDocument) Object.defineProperty(globalThis, "document", leftDocument);
});

describe("docs/link-vectors.json handshake & encryption vectors", () => {
  test("guest side reproduces host_id, commit, transcript, secrets, code and encrypted frames byte-for-byte", async () => {
    const ge = await importP256FromScalar(VECTOR.guest_ephemeral, VECTOR.example_scalars.guest_ephemeral, "ECDH");
    const gi = await importP256FromScalar(VECTOR.guest_identity, VECTOR.example_scalars.guest_identity, "ECDSA");
    const heRaw = hexToBytes(VECTOR.host_ephemeral);
    const hiRaw = hexToBytes(VECTOR.host_identity);
    const session = hexToBytes(VECTOR.session);
    const r = hexToBytes(VECTOR.r);

    expect(await deriveHostId(hiRaw)).toBe(VECTOR.host_id);

    const handshake = new GuestHandshake({
      session,
      expectedHostId: VECTOR.host_id,
      identity: gi,
      ephemeralOverride: { privateKey: ge.privateKey, publicRaw: ge.publicRaw },
      randomOverride: r,
    });

    // Step 1: 01 || commit
    const msg1 = await handshake.start();
    expect(msg1[0]).toBe(HANDSHAKE_COMMIT);
    expect(bytesToHex(msg1.subarray(1))).toBe(VECTOR.commit);

    // Step 2 -> Step 3: 03 || Ge || Gi || r || sig
    const msg2 = concatBytes(new Uint8Array([HANDSHAKE_HOST_HELLO]), heRaw, hiRaw);
    const msg3 = await handshake.handleHostHello(msg2);
    expect(msg3[0]).toBe(HANDSHAKE_GUEST_FINISH);
    expect(bytesToHex(msg3.subarray(1, 66))).toBe(VECTOR.guest_ephemeral);
    expect(bytesToHex(msg3.subarray(66, 131))).toBe(VECTOR.guest_identity);
    expect(bytesToHex(msg3.subarray(131, 163))).toBe(VECTOR.r);

    // Signatures are non-deterministic in ECDSA, so verify both our fresh signature and the vector signature.
    const transcript = hexToBytes(VECTOR.transcript);
    const guestSignInput = concatBytes(encodeText("nb-link guest"), transcript);
    expect(
      await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, gi.publicKey, asBuffer(msg3.subarray(163, 227)), guestSignInput),
    ).toBe(true);
    expect(
      await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, gi.publicKey, hexToBytes(VECTOR.guest_signature), guestSignInput),
    ).toBe(true);

    // Step 4: 04 || host_signature
    const msg4 = concatBytes(new Uint8Array([HANDSHAKE_HOST_FINISH]), hexToBytes(VECTOR.host_signature));
    const result = await handshake.handleHostFinish(msg4);

    expect(bytesToHex(result.transcript)).toBe(VECTOR.transcript);
    expect(bytesToHex(result.secrets.sharedSecret)).toBe(VECTOR.shared_secret);
    expect(bytesToHex(result.secrets.keyG2hRaw)).toBe(VECTOR.key_g2h);
    expect(bytesToHex(result.secrets.keyH2gRaw)).toBe(VECTOR.key_h2g);
    expect(result.code).toBe(VECTOR.code);
    expect(formatVerificationCode(result.code)).toBe("875 377");

    // Verify AES-256-GCM encryption/decryption against every message vector in order.
    for (const vec of VECTOR.guest_to_host) {
      const sealed = await result.cipher.encrypt(hexToBytes(vec.plain));
      expect(bytesToHex(sealed)).toBe(vec.payload);
    }
    for (const vec of VECTOR.host_to_guest) {
      const opened = await result.cipher.decrypt(hexToBytes(vec.payload));
      expect(bytesToHex(opened)).toBe(vec.plain);
    }
  });
});

describe("handshake security rejections", () => {
  async function connectOnce(host: InMemoryHost, keyStore = new MemoryLinkKeyStore()) {
    const relay = new InMemoryRelay();
    relay.register(host);
    const states: LinkConnectionState[] = [];
    const client = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "iPhone, Safari",
      keyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => states.push(s),
    });
    client.start();
    await until(() => !!states.length && !states.at(-1)!.phase.startsWith("connecting"));
    return { relay, client, states, keyStore };
  }

  test("rejects wrong host key, changed pinned key, bad signature, and malformed payloads with exact error codes", async () => {
    const ge = await importP256FromScalar(VECTOR.guest_ephemeral, VECTOR.example_scalars.guest_ephemeral, "ECDH");
    const gi = await importP256FromScalar(VECTOR.guest_identity, VECTOR.example_scalars.guest_identity, "ECDSA");
    const heRaw = hexToBytes(VECTOR.host_ephemeral);
    const hiRaw = hexToBytes(VECTOR.host_identity);
    const other = await generateIdentityKeyPair();
    const session = hexToBytes(VECTOR.session);

    // Malformed hello payload
    const badHello = new GuestHandshake({ session, expectedHostId: VECTOR.host_id, identity: gi });
    await badHello.start();
    const e1 = await failure(() => badHello.handleHostHello(new Uint8Array([HANDSHAKE_HOST_HELLO, 1, 2, 3])));
    expect(e1 instanceof LinkHandshakeError && e1.code).toBe("bad_message");

    // Wrong host key (unpinned)
    const wrongHost = new GuestHandshake({ session, expectedHostId: VECTOR.host_id, identity: gi });
    await wrongHost.start();
    const e2 = await failure(() =>
      wrongHost.handleHostHello(concatBytes(new Uint8Array([HANDSHAKE_HOST_HELLO]), heRaw, other.publicRaw)),
    );
    expect(e2 instanceof LinkHandshakeError && e2.code).toBe("wrong_host_key");

    // Changed pinned key
    const pinnedChanged = new GuestHandshake({
      session,
      expectedHostId: VECTOR.host_id,
      identity: gi,
      pinnedHostKey: other.publicRaw,
    });
    await pinnedChanged.start();
    const e3 = await failure(() =>
      pinnedChanged.handleHostHello(concatBytes(new Uint8Array([HANDSHAKE_HOST_HELLO]), heRaw, hiRaw)),
    );
    expect(e3 instanceof LinkHandshakeError && e3.code).toBe("pinned_key_changed");

    // Bad host signature
    const badSig = new GuestHandshake({
      session,
      expectedHostId: VECTOR.host_id,
      identity: gi,
      ephemeralOverride: { privateKey: ge.privateKey, publicRaw: ge.publicRaw },
      randomOverride: hexToBytes(VECTOR.r),
    });
    await badSig.start();
    await badSig.handleHostHello(concatBytes(new Uint8Array([HANDSHAKE_HOST_HELLO]), heRaw, hiRaw));
    const corruptedSig = hexToBytes(VECTOR.host_signature);
    corruptedSig[10] ^= 0x80;
    const e4 = await failure(() =>
      badSig.handleHostFinish(concatBytes(new Uint8Array([HANDSHAKE_HOST_FINISH]), corruptedSig)),
    );
    expect(e4 instanceof LinkHandshakeError && e4.code).toBe("bad_signature");
  });

  test("rejects wrong host key and sends nothing further", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    const impostor = await generateIdentityKeyPair();
    host.sendWrongIdentityKey = impostor.publicRaw;

    const { client, states } = await connectOnce(host);
    const last = states.at(-1)!;
    expect(last.phase).toBe("hosts");
    if (last.phase === "hosts") expect(last.error).toContain("Couldn't verify");
    expect(host.lastSession?.cipher).toBeNull();
    client.dispose();
  });

  test("refuses a computer whose pinned key changed until forgotten, then runs first-time check again", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    const keyStore = new MemoryLinkKeyStore();
    const otherKey = await generateIdentityKeyPair();
    // Pin a different key under this host id to simulate a key change.
    await keyStore.pinHost({ id: host.hostId, name: host.name, publicKey: otherKey.publicRaw });

    const { client, states } = await connectOnce(host, keyStore);
    expect(states.at(-1)?.phase).toBe("key_changed");
    expect(host.lastSession?.cipher).toBeNull();

    // Forgetting clears the pin and restarts first-time six-digit verification.
    await client.forgetAndReconnect({ id: host.hostId, name: host.name });
    await reaches(states, { phase: "verify" });
    const verifyState = states.at(-1)!;
    expect(verifyState.phase).toBe("verify");
    if (verifyState.phase === "verify") {
      expect(verifyState.code).toBe(host.lastSession!.code);
    }

    // Both confirmations are required before opening.
    client.confirmNumbersMatch();
    await settle(20);
    expect(states.at(-1)?.phase).toBe("verify");

    // The computer's first "not allowed yet" may arrive after the person has pressed. The press stands.
    await host.lastSession!.sendFrame(FRAME_CONTROL, 0, encodeText(JSON.stringify({ t: "state", allowed: false })));
    await settle(20);
    expect(states.at(-1)).toMatchObject({ phase: "verify", guestConfirmed: true, hostAllowed: false });

    await host.lastSession!.allowNow();
    await reaches(states, { phase: "connected" });
    const repinned = await keyStore.getPinnedHost(host.hostId);
    expect(repinned && equalBytes(repinned.publicKey, host.identity.publicRaw)).toBe(true);
    client.dispose();
  });

  test("rejects bad host signature", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    host.corruptHostSignature = true;

    const { client, states } = await connectOnce(host);
    const last = states.at(-1)!;
    expect(last.phase).toBe("hosts");
    if (last.phase === "hosts") expect(last.error).toContain("Couldn't verify");
    client.dispose();
  });

  test("rejects tampered, replayed, and reordered encrypted messages", async () => {
    const makePair = async () => {
      const host = await InMemoryHost.create("Mac Studio");
      host.autoAllow = true;
      const keyStore = new MemoryLinkKeyStore();
      await keyStore.pinHost({ id: host.hostId, name: host.name, publicKey: host.identity.publicRaw });
      const { client, states } = await connectOnce(host, keyStore);
      expect(states.at(-1)?.phase).toBe("connected");
      const session = host.lastSession!;
      return { host, client, states, session };
    };

    // 1. Tampered ciphertext bit
    {
      const { client, states, session } = await makePair();
      const goodCipher = await session.cipher!.encrypt(encodeMuxFrame(FRAME_CONTROL, 0, encodeText('{"t":"state","allowed":true}')));
      const tampered = asBuffer(goodCipher);
      tampered[tampered.byteLength - 1] ^= 0x01;
      session.sendRawEncryptedPayload(tampered);
      await reaches(states, { phase: "connected", status: "reconnecting" });
      client.dispose();
    }

    // 2. Replayed encrypted message (sending counter 1 twice)
    {
      const { client, states, session } = await makePair();
      const msg1 = await session.cipher!.encrypt(encodeMuxFrame(FRAME_CONTROL, 0, encodeText('{"t":"state","allowed":true}')));
      session.sendRawEncryptedPayload(msg1);
      await reaches(states, { phase: "connected", status: "online" });
      session.sendRawEncryptedPayload(msg1); // Replay!
      await reaches(states, { phase: "connected", status: "reconnecting" });
      client.dispose();
    }

    // 3. Reordered encrypted messages (delivering counter 2 before counter 1)
    {
      const { client, states, session } = await makePair();
      const msg1 = await session.cipher!.encrypt(encodeMuxFrame(FRAME_CONTROL, 0, encodeText('{"t":"state","allowed":true}')));
      const msg2 = await session.cipher!.encrypt(encodeMuxFrame(FRAME_CONTROL, 0, encodeText('{"t":"state","allowed":true}')));
      session.sendRawEncryptedPayload(msg2);
      session.sendRawEncryptedPayload(msg1);
      await reaches(states, { phase: "connected", status: "reconnecting" });
      client.dispose();
    }
  });

  test("sends no API traffic until BOTH host Allow and guest 'The numbers match' happen (either order)", async () => {
    // Host allows first, guest hasn't clicked "The numbers match" yet -> still blocked.
    const host = await InMemoryHost.create("Mac Studio");
    host.autoAllow = true;
    const keyStore = new MemoryLinkKeyStore();
    const { client, states } = await connectOnce(host, keyStore);

    await reaches(states, { phase: "verify", hostAllowed: true, guestConfirmed: false });
    expect(connectedMachineId()).toBe("");
    expect(host.lastSession!.receivedFrames.filter((f) => f.kind === FRAME_HTTP_REQUEST)).toHaveLength(0);

    // Once guest clicks "The numbers match", the host is pinned and traffic starts.
    client.confirmNumbersMatch();
    await reaches(states, { phase: "connected", status: "online" });
    expect(connectedMachineId()).toBe(`link:${host.hostId}`);

    const res = await fetch("/api/health");
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ ok: true, path: "/api/health" });
    client.dispose();
  });
});

describe("encrypted HTTP & WebSocket transport (streaming, credit, abort, >64 KiB)", () => {
  async function connectReady(host: InMemoryHost) {
    host.autoAllow = true;
    const relay = new InMemoryRelay();
    relay.register(host);
    const keyStore = new MemoryLinkKeyStore();
    await keyStore.pinHost({ id: host.hostId, name: host.name, publicKey: host.identity.publicRaw });
    const states: LinkConnectionState[] = [];
    const client = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "Mac, Chrome",
      keyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => states.push(s),
    });
    client.start();
    await reaches(states, { phase: "connected", status: "online" });
    return { relay, client, states, hostSession: host.lastSession! };
  }

  test("handles streaming request and response bodies, status codes (including 204/304) and headers", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    host.onHttpRequest = async (req, session) => {
      if (req.path === "/api/empty") {
        await session.sendHttpResponse(req.stream, 204, [["x-empty", "yes"]], null);
        return;
      }
      if (req.path === "/api/not-modified") {
        await session.sendHttpResponse(req.stream, 304, [["etag", '"v1"']], null);
        return;
      }
      if (req.path === "/api/stream-echo") {
        await session.sendHttpResponse(
          req.stream,
          201,
          [
            ["content-type", "application/octet-stream"],
            ["x-method", req.method],
            ["x-req-header", req.headers.find(([k]) => k.toLowerCase() === "x-custom")?.[1] ?? ""],
            ["x-multi", "one"],
            ["x-multi", "two"],
          ],
          req.body,
          { chunkSize: 11 },
        );
        return;
      }
    };

    const { client } = await connectReady(host);

    const r204 = await fetch("/api/empty");
    expect([r204.status, r204.headers.get("x-empty"), await r204.text()]).toEqual([204, "yes", ""]);

    const r304 = await fetch("/api/not-modified");
    expect([r304.status, r304.headers.get("etag")]).toEqual([304, '"v1"']);

    const reqStream = new ReadableStream<Uint8Array>({
      start(c) {
        c.enqueue(encodeText("chunk-one-"));
        c.enqueue(encodeText("chunk-two-🌊"));
        c.close();
      },
    });
    const res = await fetch("/api/stream-echo", {
      method: "POST",
      headers: { "X-Custom": "hello" },
      body: reqStream,
    });
    expect(res.status).toBe(201);
    expect(res.headers.get("x-method")).toBe("POST");
    expect(res.headers.get("x-req-header")).toBe("hello");
    expect(res.headers.get("x-multi")).toBe("one, two");

    const receivedChunks: string[] = [];
    const reader = res.body!.getReader();
    const decoder = new TextDecoder();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      receivedChunks.push(decoder.decode(value, { stream: true }));
    }
    expect(receivedChunks.length).toBeGreaterThan(1);
    expect(receivedChunks.join("")).toBe("chunk-one-chunk-two-🌊");
    client.dispose();
  });

  test("transfers big bodies (> 2 MiB both ways) across initial 1 MiB credit limit", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    let hostHash = "";
    host.onHttpRequest = async (req, session) => {
      hostHash = bytesToHex(await sha256(req.body));
      await session.sendHttpResponse(req.stream, 200, [["content-type", "application/octet-stream"]], req.body);
    };

    const { client } = await connectReady(host);
    const big = new Uint8Array(2_300_000);
    for (let i = 0; i < big.length; i++) big[i] = (i * 31 + 7) & 0xff;
    const expectedHash = bytesToHex(await sha256(big));

    const response = await fetch("/api/big", { method: "POST", body: big });
    expect(response.status).toBe(200);
    const echoed = new Uint8Array(await response.arrayBuffer());
    expect(echoed.byteLength).toBe(big.byteLength);
    expect(hostHash).toBe(expectedHash);
    expect(bytesToHex(await sha256(echoed))).toBe(expectedHash);
    client.dispose();
  });

  test("enforces backpressure credit when consumer pauses reading, then resumes when read", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    let bytesSentByHost = 0;
    let sendFinished = false;
    const totalBytes = STREAM_INITIAL_CREDIT + 512 * 1024;
    const payload = new Uint8Array(totalBytes);
    payload.fill(0x5a);

    host.onHttpRequest = async (req, session) => {
      await session.sendHttpResponse(req.stream, 200, [], payload, {
        onChunkSent: (offset) => {
          bytesSentByHost = offset;
        },
      });
      sendFinished = true;
    };

    const { client } = await connectReady(host);
    const response = await fetch("/api/backpressure");
    expect(response.status).toBe(200);
    await settle(60);

    // Without the consumer pulling from response.body, host must stall around the 1 MiB initial stream credit.
    expect(sendFinished).toBe(false);
    expect(bytesSentByHost).toBeLessThanOrEqual(STREAM_INITIAL_CREDIT + MAX_CHUNK_BYTES);

    // Once the consumer reads, credit flows back and the full body completes.
    const received = new Uint8Array(await response.arrayBuffer());
    expect(received.byteLength).toBe(totalBytes);
    expect(sendFinished).toBe(true);
    client.dispose();
  });

  test("terminates session when a misbehaving host violates receive credit", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    host.ignoreCreditLimit = true;
    const oversized = new Uint8Array(STREAM_INITIAL_CREDIT + 128 * 1024);
    host.onHttpRequest = async (req, session) => {
      await session.sendHttpResponse(req.stream, 200, [], oversized);
    };

    const { client, states } = await connectReady(host);
    const response = await fetch("/api/overflow");
    // Do not read so the guest never replenishes credit; host overflows 1 MiB and guest kills the session.
    await reaches(states, { phase: "connected", status: "reconnecting" });
    expect(await failure(() => response.arrayBuffer())).not.toBeNull();
    client.dispose();
  });

  test("handles AbortSignal before request, before headers, and mid-stream with CANCEL frames", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    host.onHttpRequest = async (req, session) => {
      if (req.path === "/api/hang-head") return; // Never answers.
      if (req.path === "/api/hang-body") {
        await session.sendFrame(FRAME_HTTP_RESPONSE, req.stream, encodeText(JSON.stringify({ status: 200, headers: [] })));
        await session.sendFrame(FRAME_HTTP_BODY, req.stream, encodeText("part1"));
        return; // Leaves stream open.
      }
    };

    const { client, hostSession } = await connectReady(host);

    // 1. Pre-aborted signal sends nothing.
    const pre = new AbortController();
    pre.abort();
    const beforeCount = hostSession.receivedFrames.length;
    const preErr = await failure(() => fetch("/api/hang-head", { signal: pre.signal }));
    expect(preErr?.name).toBe("AbortError");
    expect(hostSession.receivedFrames.length).toBe(beforeCount);

    // 2. Abort while waiting for response headers.
    const headAbort = new AbortController();
    const pending = fetch("/api/hang-head", { signal: headAbort.signal });
    await settle(25);
    headAbort.abort();
    const headErr = await failure(() => pending);
    expect(headErr?.name).toBe("AbortError");
    await until(() => hostSession.cancelledStreams.size > 0);
    expect([...hostSession.cancelledStreams.values()]).toContain("aborted");

    // 3. Abort mid-stream while reading response body.
    const bodyAbort = new AbortController();
    const res = await fetch("/api/hang-body", { signal: bodyAbort.signal });
    const reader = res.body!.getReader();
    const first = await reader.read();
    expect(decodeText(first.value!)).toBe("part1");
    bodyAbort.abort();
    const bodyErr = await failure(() => reader.read());
    expect(bodyErr?.name).toBe("AbortError");
    await until(() => hostSession.cancelledStreams.size >= 2);
    expect(hostSession.cancelledStreams.size).toBe(2);
    client.dispose();
  });

  test("tunnels WebSockets with >64 KiB text and binary messages, binaryType and close codes", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    const { client } = await connectReady(host);

    const ws = new WebSocket(`${SITE}/api/projects/p1/terminal/ws`, ["nb-term.1"]);
    expect(ws.readyState).toBe(0);
    expect(() => ws.send("too-early")).toThrow();

    await new Promise<void>((resolve) => {
      ws.onopen = () => resolve();
    });
    expect(ws.readyState).toBe(1);
    expect(ws.protocol).toBe("nb-term.1");

    // 1. Text message > 64 KiB with multi-byte UTF-8 characters crossing 64 KiB chunk boundaries.
    const bigText = "Hello 🌊 world! ".repeat(10_000); // > 170 KiB UTF-8
    expect(encodeText(bigText).byteLength).toBeGreaterThan(150_000);
    const echoedText = new Promise<unknown>((resolve) => {
      ws.onmessage = (e) => resolve(e.data);
    });
    ws.send(bigText);
    expect(await echoedText).toBe(bigText);

    // 2. Binary message > 64 KiB with binaryType = "arraybuffer".
    ws.binaryType = "arraybuffer";
    const bigBin = new Uint8Array(190_000);
    for (let i = 0; i < bigBin.length; i++) bigBin[i] = (i * 13) & 0xff;
    const echoedBuf = new Promise<unknown>((resolve) => {
      ws.onmessage = (e) => resolve(e.data);
    });
    ws.send(bigBin);
    const gotBuf = await echoedBuf;
    expect(gotBuf instanceof ArrayBuffer).toBe(true);
    expect(equalBytes(new Uint8Array(gotBuf as ArrayBuffer), bigBin)).toBe(true);

    // 3. Binary message with binaryType = "blob".
    ws.binaryType = "blob";
    const smallBin = new Uint8Array([1, 2, 3, 4, 255]);
    const echoedBlob = new Promise<unknown>((resolve) => {
      ws.onmessage = (e) => resolve(e.data);
    });
    ws.send(smallBin);
    const gotBlob = await echoedBlob;
    expect(gotBlob instanceof Blob).toBe(true);
    expect(equalBytes(new Uint8Array(await (gotBlob as Blob).arrayBuffer()), smallBin)).toBe(true);

    // 4. Multiple >64 KiB WebSocket binary messages totaling > 1.2 MiB exercise WS credit replenishment both ways.
    ws.binaryType = "arraybuffer";
    for (let round = 0; round < 6; round++) {
      const chunk = new Uint8Array(220_000);
      chunk.fill((round + 1) * 17);
      const reply = new Promise<ArrayBuffer>((resolve) => {
        ws.onmessage = (e) => resolve(e.data as ArrayBuffer);
      });
      ws.send(chunk);
      const got = new Uint8Array(await reply);
      expect(got.byteLength).toBe(220_000);
      expect(got[0]).toBe((round + 1) * 17);
      expect(got[219_999]).toBe((round + 1) * 17);
    }

    // 5. Close code validation & clean close handshake with custom 4xxx code and reason.
    expect(() => ws.close(2000)).toThrow();
    const closed = new Promise<CloseEvent>((resolve) => {
      ws.onclose = (e) => resolve(e);
    });
    ws.close(4001, "finished");
    const closeEv = await closed;
    expect([closeEv.code, closeEv.reason, closeEv.wasClean, ws.readyState]).toEqual([4001, "finished", true, 3]);
    client.dispose();
  });

  test("enforces max 128 concurrent open streams and refuses requests before both confirmations", async () => {
    const key = await crypto.subtle.importKey("raw", hexToBytes(VECTOR.key_g2h), { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
    const cipher = new LinkCipher(key, key);
    const sent: Uint8Array[] = [];
    const mux = new LinkMux({
      cipher,
      deviceName: "Test",
      initialHostName: "Mac",
      alreadyPinned: false,
      sendEncryptedPayload: (p) => sent.push(p),
    });
    await until(() => sent.length > 0);
    expect(sent).toHaveLength(1); // Only the initial `about` frame.

    // Refuses traffic while unconfirmed / unallowed without sending anything on the wire.
    expect(await failure(() => mux.fetch("/api/health", "/api/health"))).not.toBeNull();
    mux.confirmGuest();
    expect(await failure(() => mux.fetch("/api/health", "/api/health"))).not.toBeNull();
    expect(sent).toHaveLength(1);

    // Simulate host allowing the device -> now ready; open 128 streams and verify the 129th fails cleanly.
    const hostCipher = new LinkCipher(key, key);
    await mux.receiveEncrypted(await hostCipher.encrypt(encodeMuxFrame(FRAME_CONTROL, 0, encodeText('{"t":"state","allowed":true}'))));
    expect(mux.isReady).toBe(true);
    const pending: Promise<Response>[] = [];
    for (let i = 0; i < 128; i++) {
      pending.push(mux.fetch(`/api/s/${i}`, `/api/s/${i}`).catch(() => new Response(null, { status: 500 })));
    }
    expect(mux.openStreamCount).toBe(128);
    const err129 = await failure(() => mux.fetch("/api/s/129", "/api/s/129"));
    expect(err129?.message).toContain("Too many open requests");
    mux.close();
    await Promise.all(pending);
  });
});

describe("relay reconnect, token expiry, live host list, and two tabs", () => {
  test("reconnects automatically after a network drop and returns to sign-in only when token expires (4401)", async () => {
    const host = await InMemoryHost.create("Mac Studio");
    host.autoAllow = true;
    const relay = new InMemoryRelay();
    relay.register(host);
    const keyStore = new MemoryLinkKeyStore();
    await keyStore.pinHost({ id: host.hostId, name: host.name, publicKey: host.identity.publicRaw });

    const states: LinkConnectionState[] = [];
    const client = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "Mac, Chrome",
      keyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => states.push(s),
    });
    client.start();
    await reaches(states, { phase: "connected", status: "online" });

    // Simulate network drop (1006): reconnects automatically without asking to sign in again.
    relay.sockets.at(-1)!.drop(1006);
    await reaches(states, { phase: "connected", status: "reconnecting" });
    await reaches(states, { phase: "connected", status: "online" });
    expect((await fetch("/api/ping")).status).toBe(200);

    // Token expiry (4401): the app keeps its computer, and nothing it asks for goes to the website instead.
    relay.rejectWithCloseCode = RELAY_CLOSE_TOKEN;
    relay.sockets.at(-1)!.drop(RELAY_CLOSE_TOKEN);
    await reaches(states, { phase: "token_expired" });
    expect(connectedMachineId()).toBe(`link:${host.hostId}`);
    expect(await failure(() => fetch("/api/threads"))).toBeInstanceOf(TypeError);
    expect(askedWebsite).toEqual([]);
    client.dispose();
  });

  /** One computer that knows this browser already, open in the app. */
  async function opened(relay = new InMemoryRelay()) {
    const host = await InMemoryHost.create("Mac Studio");
    host.autoAllow = true;
    relay.register(host);
    const keyStore = new MemoryLinkKeyStore();
    await keyStore.pinHost({ id: host.hostId, name: host.name, publicKey: host.identity.publicRaw });
    const states: LinkConnectionState[] = [];
    const client = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "iPhone, Safari",
      keyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => states.push(s),
    });
    client.start();
    await reaches(states, { phase: "connected", status: "online" });
    return { host, relay, keyStore, states, client };
  }

  test("after leaving a computer nothing the app still asks for goes to the website", async () => {
    const { client } = await opened();
    client.backToHosts();
    expect(await failure(() => fetch("/api/threads/t1/send", { method: "POST", body: "secret" }))).toBeInstanceOf(TypeError);
    client.dispose();
    expect(await failure(() => fetch("/api/threads"))).toBeInstanceOf(TypeError);
    expect(askedWebsite).toEqual([]);
  });

  test("the app of one computer never talks to another one", async () => {
    const { client, relay, keyStore, states } = await opened();
    const other = await InMemoryHost.create("Linux Box");
    other.autoAllow = true;
    relay.register(other);
    await keyStore.pinHost({ id: other.hostId, name: other.name, publicKey: other.identity.publicRaw });
    client.backToHosts();
    client.selectHost({ id: other.hostId, name: other.name });
    await reaches(states, { phase: "other_computer" });
    expect(states.at(-1)).toMatchObject({ host: { id: other.hostId } });
    expect(await failure(() => fetch("/api/threads"))).toBeInstanceOf(TypeError);
    expect(other.lastSession!.receivedFrames.filter((f) => f.kind === FRAME_HTTP_REQUEST)).toHaveLength(0);
    client.dispose();
  });

  test("refuses a session that it didn't ask for", async () => {
    const { client, relay, host } = await opened();
    const session = "f".repeat(32);
    relay.sockets.at(-1)!.deliverText(JSON.stringify({ t: "opened", session, host: host.hostId }));
    expect(relay.told.at(-1)).toEqual({ t: "close", session });
    // The one that works goes on.
    expect((await fetch("/api/ping")).status).toBe(200);
    client.dispose();
  });

  test("a connection that died in the background is replaced as soon as someone is back", async () => {
    const { client, relay, states } = await opened();
    const before = relay.sockets.length;
    relay.silent = true;
    window.dispatchEvent(new Event("online"));
    await reaches(states, { phase: "connected", status: "reconnecting" });
    relay.silent = false;
    await reaches(states, { phase: "connected", status: "online" });
    expect(relay.sockets.length).toBeGreaterThan(before);
    client.dispose();
  }, 20_000);

  test("keeps trying when the computer can't be verified for a moment, with the app still open", async () => {
    const { client, relay, host, states } = await opened();
    host.corruptHostSignature = true;
    relay.sockets.at(-1)!.drop(1006);
    await until(() => states.some((s) => s.phase === "connected" && !!s.notice?.includes("Couldn't verify")));
    expect(states.at(-1)).toMatchObject({ phase: "connected", status: "reconnecting" });
    host.corruptHostSignature = false;
    await reaches(states, { phase: "connected", status: "online" });
    client.dispose();
  }, 20_000);

  test("waits longer each time while the relay lets nobody in", async () => {
    const { client, relay, states } = await opened();
    const before = relay.sockets.length;
    relay.rejectWithCloseCode = 1011;
    relay.sockets.at(-1)!.drop(1006);
    await settle(2_000);
    // After 0.5 s and 1.5 s. Without waiting longer it would be 4.
    expect(relay.sockets.length - before).toBeLessThanOrEqual(2);
    expect(states.at(-1)).toMatchObject({ phase: "connected", status: "reconnecting" });
    client.dispose();
  });

  test("an answer that breaks off looks like a lost connection, so nothing is offered to be sent twice", async () => {
    const { client, relay, host } = await opened();
    host.onHttpRequest = async (req, session) => {
      await session.sendFrame(FRAME_HTTP_RESPONSE, req.stream, encodeText(JSON.stringify({ status: 200, headers: [] })));
    };
    const answer = await fetch("/api/threads/t1/send", { method: "POST", body: "hello" });
    const reading = failure(() => answer.text());
    relay.sockets.at(-1)!.drop(1006);
    expect(await reading).toBeInstanceOf(TypeError);
    client.dispose();
  });

  test("many small messages use up no credit", async () => {
    const { client, host } = await opened();
    host.onWsOpen = (req, session) => session.sendWsOpened(req.stream);
    let arrived = 0;
    host.onWsMessage = () => void arrived++;
    const socket = new WebSocket("wss://code.norfbay.ai/api/pty");
    await new Promise((resolve) => (socket.onopen = resolve));
    for (let i = 0; i < 300; i++) socket.send(i % 3 ? "x" : "");
    await until(() => arrived === 300);
    const { liveMux } = client as unknown as { liveMux: { connSendCredit: number } };
    await until(() => liveMux.connSendCredit === CONNECTION_INITIAL_CREDIT);
    expect(liveMux.connSendCredit).toBe(CONNECTION_INITIAL_CREDIT);
    client.dispose();
  });

  test("lists multiple computers live and lets two tabs share one identity key without conflict", async () => {
    const mac = await InMemoryHost.create("Mac Studio");
    const linux = await InMemoryHost.create("Linux Box");
    const relay = new InMemoryRelay();
    relay.register(mac);
    relay.register(linux);

    const sharedKeyStore = new MemoryLinkKeyStore();
    const tab1States: LinkConnectionState[] = [];
    const tab2States: LinkConnectionState[] = [];

    const tab1 = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "Mac, Chrome",
      keyStore: sharedKeyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => tab1States.push(s),
    });
    const tab2 = new LinkGuestClient({
      session: makeAuthSession(),
      deviceName: "Mac, Chrome",
      keyStore: sharedKeyStore,
      WebSocketCtor: relay.createWebSocketCtor(),
      onState: (s) => tab2States.push(s),
    });

    tab1.start();
    tab2.start();
    await until(() => [tab1States, tab2States].every((seen) => { const now = seen.at(-1); return now?.phase === "hosts" && now.hosts.length === 2; }));

    // With 2 hosts online, neither auto-opens; both see the live list.
    expect(tab1States.at(-1)).toMatchObject({ phase: "hosts", hosts: [{ id: mac.hostId, name: "Mac Studio" }, { id: linux.hostId, name: "Linux Box" }] });
    expect(tab2States.at(-1)?.phase).toBe("hosts");

    // Tab 1 verifies and pins Mac Studio.
    tab1.selectHost({ id: mac.hostId, name: "Mac Studio" });
    await reaches(tab1States, { phase: "verify" });
    tab1.confirmNumbersMatch();
    await mac.lastSession!.allowNow();
    await reaches(tab1States, { phase: "connected", status: "online" });
    expect(tab1States.at(-1)).toMatchObject({ phase: "connected", host: { id: mac.hostId, name: "Mac Studio" }, status: "online" });

    // Tab 2 connects to Mac Studio using the SAME shared identity key and pinned record -> opens directly with no second 6-digit check!
    tab2.selectHost({ id: mac.hostId, name: "Mac Studio" });
    await reaches(tab2States, { phase: "connected", status: "online" });
    expect(tab2States.at(-1)).toMatchObject({ phase: "connected", host: { id: mac.hostId, name: "Mac Studio" }, status: "online" });

    tab1.dispose();
    tab2.dispose();
  });
});

describe("OIDC PKCE sign-in on code.norfbay.ai", () => {
  test("redirects with PKCE S256, state, nonce; removes code at once; stores token in sessionStorage only", async () => {
    const issued = new Map<string, { challenge: string; nonce: string; redirectUri: string }>();
    const mockFetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === `${NORFBAY_ISSUER}/.well-known/openid-configuration`) {
        return Response.json({
          issuer: NORFBAY_ISSUER,
          authorization_endpoint: `${NORFBAY_ISSUER}/oauth/v2/authorize`,
          token_endpoint: `${NORFBAY_ISSUER}/oauth/v2/token`,
        });
      }
      if (url === `${NORFBAY_ISSUER}/oauth/v2/token`) {
        const form = new URLSearchParams(String(init?.body ?? ""));
        const code = form.get("code") ?? "";
        const entry = issued.get(code);
        const verifier = form.get("code_verifier") ?? "";
        const derivedChallenge = toBase64Url(await sha256(encodeText(verifier)));
        if (!entry || derivedChallenge !== entry.challenge || form.get("client_id") !== NORFBAY_CLIENT_ID) {
          return Response.json({ error: "invalid_grant" }, { status: 400 });
        }
        const now = Math.floor(Date.now() / 1000);
        return Response.json({
          id_token: makeFakeJwt({
            iss: NORFBAY_ISSUER,
            aud: NORFBAY_CLIENT_ID,
            azp: NORFBAY_CLIENT_ID,
            sub: "acct-42",
            name: "Sam Rivera",
            email: "sam@example.com",
            nonce: entry.nonce,
            iat: now,
            exp: now + 3600,
          }),
        });
      }
      return new Response("not found", { status: 404 });
    }) as typeof fetch;

    await beginSignIn({ fetchImpl: mockFetch });
    expect(assignedUrls).toHaveLength(1);
    const authUrl = new URL(assignedUrls[0]);
    expect(authUrl.origin + authUrl.pathname).toBe(`${NORFBAY_ISSUER}/oauth/v2/authorize`);
    expect(authUrl.searchParams.get("client_id")).toBe(NORFBAY_CLIENT_ID);
    expect(authUrl.searchParams.get("scope")).toBe("openid email profile");
    expect(authUrl.searchParams.get("code_challenge_method")).toBe("S256");
    expect(authUrl.searchParams.get("redirect_uri")).toBe(`${SITE}/signed-in`);
    expect(localStorageMap.size).toBe(0);

    const state = authUrl.searchParams.get("state")!;
    const nonce = authUrl.searchParams.get("nonce")!;
    const challenge = authUrl.searchParams.get("code_challenge")!;
    issued.set("code-123", { challenge, nonce, redirectUri: `${SITE}/signed-in` });

    visit(`${SITE}/signed-in?code=code-123&state=${encodeURIComponent(state)}`);
    const callback = consumeAuthCallback();
    // Code and state leave the address bar immediately.
    expect(replacedUrls).toEqual(["/"]);
    expect(location.search).toBe("");
    expect(callback).toEqual({ code: "code-123", state, error: null, expected: true });

    const session = await completeSignIn(callback!, { fetchImpl: mockFetch });
    expect(session).toMatchObject({ sub: "acct-42", name: "Sam Rivera", email: "sam@example.com" });
    expect(getLinkSession()?.idToken).toBe(session.idToken);
    expect(localStorageMap.size).toBe(0);

    // Replaying the same callback fails because pending state was consumed once.
    expect(await failure(() => completeSignIn(callback!, { fetchImpl: mockFetch }))).not.toBeNull();
  });

  const discovery = (async () =>
    Response.json({ issuer: NORFBAY_ISSUER, authorization_endpoint: `${NORFBAY_ISSUER}/a`, token_endpoint: `${NORFBAY_ISSUER}/t` })) as unknown as typeof fetch;

  test("comes back to where the page was, and an answer to nothing changes nothing", async () => {
    visit(`${SITE}/?project=p1&thread=t1`);
    await beginSignIn({ fetchImpl: discovery });
    const state = new URL(assignedUrls[0]).searchParams.get("state")!;
    visit(`${SITE}/signed-in?code=c&state=made-up`);
    expect(consumeAuthCallback()).toMatchObject({ expected: false });
    visit(`${SITE}/signed-in?code=c&state=${state}`);
    expect(consumeAuthCallback()).toMatchObject({ expected: true });
    expect(replacedUrls).toEqual(["/", "/?project=p1&thread=t1"]);
    // Never to another website, whatever is stored.
    const pending = JSON.parse(sessionStorageMap.get("nb-link:auth-pending")!) as Record<string, unknown>;
    sessionStorageMap.set("nb-link:auth-pending", JSON.stringify({ ...pending, returnTo: "//evil.example/x" }));
    visit(`${SITE}/signed-in?code=c&state=${state}`);
    consumeAuthCallback();
    expect(replacedUrls.at(-1)).toBe("/");
  });

  test("asks who it is after someone signed out here, and only then", async () => {
    await beginSignIn({ fetchImpl: discovery });
    signOutHere();
    await beginSignIn({ fetchImpl: discovery });
    expect(assignedUrls.map((url) => new URL(url).searchParams.get("prompt"))).toEqual([null, "login"]);
  });

  test("says that sign-in can't be reached, not the computer", async () => {
    const offline = (async () => {
      throw new TypeError("Failed to fetch");
    }) as unknown as typeof fetch;
    expect((await failure(() => beginSignIn({ fetchImpl: offline })))?.message).toContain("Couldn't reach NorfBay sign-in");
  });

  test("connecting to a computer another way ends the way through NorfBay in this tab", () => {
    sessionStorageMap.set(LINK_SESSION_KEY, "{}");
    showMachine(null);
    expect(sessionStorageMap.has(LINK_SESSION_KEY)).toBe(true);
    showMachine(saveMachine({ label: "mac", url: "https://mac.tail1234.ts.net", source: "manual" }).id);
    expect(sessionStorageMap.has(LINK_SESSION_KEY)).toBe(false);
  });

  test("rejects wrong state, wrong nonce, wrong issuer/audience, and expired ID tokens", async () => {
    const discoveryFetch = (idToken: string) =>
      (async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("openid-configuration")) {
          return Response.json({
            issuer: NORFBAY_ISSUER,
            authorization_endpoint: `${NORFBAY_ISSUER}/oauth/v2/authorize`,
            token_endpoint: `${NORFBAY_ISSUER}/oauth/v2/token`,
          });
        }
        return Response.json({ id_token: idToken });
      }) as typeof fetch;

    const now = Math.floor(Date.now() / 1000);
    const badTokens: Array<[string, Record<string, unknown>]> = [
      ["wrong nonce", { iss: NORFBAY_ISSUER, aud: NORFBAY_CLIENT_ID, sub: "u", nonce: "wrong", iat: now, exp: now + 300 }],
      ["expired", { iss: NORFBAY_ISSUER, aud: NORFBAY_CLIENT_ID, sub: "u", nonce: "EXPECTED", iat: now - 600, exp: now - 10 }],
      ["wrong aud", { iss: NORFBAY_ISSUER, aud: "other-client", sub: "u", nonce: "EXPECTED", iat: now, exp: now + 300 }],
      ["wrong iss", { iss: "https://evil.example", aud: NORFBAY_CLIENT_ID, sub: "u", nonce: "EXPECTED", iat: now, exp: now + 300 }],
    ];

    for (const [label, claims] of badTokens) {
      assignedUrls = [];
      await beginSignIn({ fetchImpl: discoveryFetch("") });
      const authUrl = new URL(assignedUrls[0]);
      const state = authUrl.searchParams.get("state")!;
      const nonce = authUrl.searchParams.get("nonce")!;
      const finalClaims = { ...claims, nonce: claims.nonce === "EXPECTED" ? nonce : claims.nonce };
      const err = await failure(() =>
        completeSignIn({ code: "c", state, error: null }, { fetchImpl: discoveryFetch(makeFakeJwt(finalClaims)) }),
      );
      expect([label, err !== null]).toEqual([label, true]);
    }

    // Wrong state rejected before touching token endpoint.
    assignedUrls = [];
    await beginSignIn({ fetchImpl: discoveryFetch("") });
    expect(
      await failure(() => completeSignIn({ code: "c", state: "forged-state", error: null }, { fetchImpl: discoveryFetch("") })),
    ).not.toBeNull();
  });
});

describe("worker CSP, computer /api/account client, and account_changed event", () => {
  test("worker CSP allows only https://auth.norfbay.com and wss://link.norfbay.ai for NorfBay link", async () => {
    const assets = { fetch: async () => new Response("<html>", { headers: { "Content-Type": "text/html" } }) };
    const res = await worker.fetch(new Request(`${SITE}/signed-in`), { ASSETS: assets });
    const policy = res.headers.get("Content-Security-Policy")!;
    expect(policy).toContain("https://auth.norfbay.com");
    expect(policy).toContain("wss://link.norfbay.ai");
    expect(policy).not.toContain("*.norfbay");
    expect(res.headers.get("Cache-Control")).toBe("no-cache");
  });

  test("accountApi uses the exact /api/account contract routes and payloads", async () => {
    const seen: Array<{ method: string; url: string; body: string }> = [];
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      seen.push({ method: init?.method ?? "GET", url: String(input), body: String(init?.body ?? "") });
      return Response.json({ ok: true, url: "https://auth.norfbay.com/oauth/v2/authorize" });
    }) as typeof fetch;

    await accountApi.get();
    await accountApi.startSignIn();
    await accountApi.setLink(true);
    await accountApi.allowDevice("dev/1", "482913");
    await accountApi.removeDevice("dev/1");
    await accountApi.signOut();

    expect(seen).toEqual([
      { method: "GET", url: "/api/account", body: "" },
      { method: "POST", url: "/api/account/sign-in", body: "" },
      { method: "PUT", url: "/api/account/link", body: '{"on":true}' },
      { method: "POST", url: "/api/account/devices/dev%2F1/allow", body: '{"code":"482913"}' },
      { method: "DELETE", url: "/api/account/devices/dev%2F1", body: "" },
      { method: "DELETE", url: "/api/account/sign-in", body: "" },
    ]);
  });

  test("eventSocket dispatches account_changed for both wrapped and bare event envelopes", async () => {
    const fakeDoc = Object.assign(new EventTarget(), { hidden: false });
    Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true });
    let createdSocket: { onopen: (() => void) | null; onmessage: ((e: { data: string }) => void) | null; close: () => void; readyState: number } | null = null;
    globalThis.WebSocket = class {
      static readonly OPEN = 1;
      static readonly CONNECTING = 0;
      readyState = 1;
      onopen: (() => void) | null = null;
      onmessage: ((e: { data: string }) => void) | null = null;
      onclose: (() => void) | null = null;
      constructor() {
        createdSocket = this;
      }
      send() {}
      close() {}
    } as unknown as typeof WebSocket;

    let fired = 0;
    const listener = () => fired++;
    window.addEventListener(ACCOUNT_CHANGED, listener);
    try {
      const sock = openEventSocket({ onMessage: () => {}, onUp: () => {}, onDown: () => {} });
      createdSocket!.onmessage?.({ data: JSON.stringify({ event: { type: "account_changed" } }) });
      createdSocket!.onmessage?.({ data: JSON.stringify({ type: "account_changed" }) });
      createdSocket!.onmessage?.({ data: JSON.stringify({ event: { type: "other" } }) });
      sock.close();
      expect(fired).toBe(2);
    } finally {
      window.removeEventListener(ACCOUNT_CHANGED, listener);
      Reflect.deleteProperty(globalThis, "document");
    }
  });

  test("isLocalComputer is true only on this computer, never on code.norfbay.ai or Tailscale", () => {
    visit("http://127.0.0.1:7337/");
    expect(isLocalComputer()).toBe(true);
    visit("http://localhost:7337/");
    expect(isLocalComputer()).toBe(true);
    visit(`${SITE}/`);
    expect(isLocalComputer()).toBe(false);
    visit("https://mac.tail1234.ts.net/");
    expect(isLocalComputer()).toBe(false);
    expect(describeThisBrowser({ userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Version/18.0 Mobile/15E148 Safari/604.1" } as Navigator)).toBe("iPhone, Safari");
  });

  test("loopback meta overrides count only for localhost/127.0.0.1 and ignore remote origins", () => {
    const metas = new Map<string, string>();
    const fakeDoc = {
      querySelector(sel: string) {
        const match = /^meta\[name="([^"]+)"\]$/.exec(sel);
        const content = match ? metas.get(match[1]) : undefined;
        return content === undefined ? null : { getAttribute: (attr: string) => (attr === "content" ? content : null) };
      },
    };
    Object.defineProperty(globalThis, "document", { value: fakeDoc, configurable: true });
    try {
      expect(defaultLinkIssuer()).toBe(NORFBAY_ISSUER);
      expect(defaultLinkRelayUrl()).toBe(NORFBAY_RELAY_URL);

      metas.set("nb-link-issuer", "http://localhost:7411/");
      metas.set("nb-link-relay", "ws://127.0.0.1:8787/");
      expect(defaultLinkIssuer()).toBe("http://localhost:7411");
      expect(defaultLinkRelayUrl()).toBe("ws://127.0.0.1:8787");

      metas.set("nb-link-issuer", "https://evil.example");
      metas.set("nb-link-relay", "wss://evil.example");
      expect(defaultLinkIssuer()).toBe(NORFBAY_ISSUER);
      expect(defaultLinkRelayUrl()).toBe(NORFBAY_RELAY_URL);
    } finally {
      Reflect.deleteProperty(globalThis, "document");
    }
  });
});
