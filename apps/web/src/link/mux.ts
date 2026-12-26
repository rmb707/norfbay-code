/**
 * Encrypted stream multiplexer for NorfBay link (docs/link.md).
 *
 * Carries `/api/*` HTTP requests (with streaming request and response bodies, abort, headers and
 * status codes) and `/api/*` WebSockets (with >64 KiB fragmentation, binaryType and close codes)
 * over one AES-256-GCM session with two-way stream and connection credit flow control.
 */
import { VirtualWebSocket } from "../daemonTransport";
import { asBuffer, concatBytes, decodeText, encodeText } from "./bytes";
import type { LinkCipher } from "./crypto";

export const FRAME_CONTROL = 0x01;
export const FRAME_HTTP_REQUEST = 0x10;
export const FRAME_HTTP_BODY = 0x11;
export const FRAME_HTTP_END = 0x12;
export const FRAME_HTTP_RESPONSE = 0x13;
export const FRAME_CANCEL = 0x14;
export const FRAME_CREDIT = 0x15;
export const FRAME_WS_OPEN = 0x20;
export const FRAME_WS_OPENED = 0x21;
export const FRAME_WS_TEXT = 0x22;
export const FRAME_WS_BINARY = 0x23;
export const FRAME_WS_CLOSE = 0x24;

export const STREAM_INITIAL_CREDIT = 1024 * 1024;
export const CONNECTION_INITIAL_CREDIT = 8 * 1024 * 1024;
export const MAX_CHUNK_BYTES = 64 * 1024;
export const MAX_OPEN_STREAMS = 128;

const STREAM_CREDIT_REPLENISH_AT = 256 * 1024;
const CONNECTION_CREDIT_REPLENISH_AT = 512 * 1024;
const MAX_WS_MESSAGE_BYTES = 32 * 1024 * 1024;
const EMPTY = new Uint8Array(0);
const NULL_BODY_STATUSES = new Set([101, 204, 205, 304]);

export interface MuxFrame {
  kind: number;
  stream: number;
  body: Uint8Array<ArrayBuffer>;
}

export function encodeMuxFrame(kind: number, stream: number, body: Uint8Array = EMPTY): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(5 + body.byteLength);
  out[0] = kind;
  new DataView(out.buffer).setUint32(1, stream >>> 0, false);
  out.set(body, 5);
  return out;
}

export function decodeMuxFrame(plain: Uint8Array): MuxFrame {
  if (plain.byteLength < 5) throw new Error("Truncated link frame.");
  const view = new DataView(plain.buffer, plain.byteOffset, 5);
  return {
    kind: plain[0],
    stream: view.getUint32(1, false),
    body: asBuffer(plain.subarray(5)),
  };
}

export function encodeCreditBody(amount: number): Uint8Array<ArrayBuffer> {
  const buf = new Uint8Array(4);
  new DataView(buf.buffer).setUint32(0, amount >>> 0, false);
  return buf;
}

export function decodeCreditBody(body: Uint8Array): number {
  if (body.byteLength !== 4) throw new Error("Malformed credit frame.");
  return new DataView(body.buffer, body.byteOffset, 4).getUint32(0, false);
}

export interface HostControlState {
  allowed: boolean;
  name: string;
}

export interface LinkMuxOptions {
  cipher: LinkCipher;
  deviceName: string;
  initialHostName: string;
  /** True only when this browser already pinned this host's key in an earlier verified session. */
  alreadyPinned: boolean;
  sendEncryptedPayload: (payload: Uint8Array<ArrayBuffer>) => void;
  onStateChange?: (state: HostControlState) => void;
  onFatalError?: (error: Error) => void;
}

interface CreditWaiter {
  resolve: () => void;
  reject: (error: Error) => void;
}

interface HttpStreamState {
  type: "http";
  id: number;
  sendCredit: number;
  recvCredit: number;
  recvPendingCredit: number;
  creditWaiters: CreditWaiter[];
  headResolved: boolean;
  nullBody: boolean;
  recvEnded: boolean;
  cancelled: boolean;
  resolveHead: (response: Response) => void;
  rejectHead: (error: Error) => void;
  controller: ReadableStreamDefaultController<Uint8Array> | null;
  controllerClosed: boolean;
  queue: Uint8Array<ArrayBuffer>[];
  queuedBytes: number;
  abortController: AbortController;
  signalCleanup: (() => void) | null;
}

interface WsStreamState {
  type: "ws";
  id: number;
  sendCredit: number;
  recvCredit: number;
  recvPendingCredit: number;
  creditWaiters: CreditWaiter[];
  socket: LinkWebSocket;
  fragKind: number | null;
  frags: Uint8Array<ArrayBuffer>[];
  fragBytes: number;
}

type StreamState = HttpStreamState | WsStreamState;

function abortError(signal?: AbortSignal | null): Error {
  if (signal?.reason instanceof Error) return signal.reason;
  if (signal?.reason !== undefined) return new DOMException(String(signal.reason), "AbortError");
  return new DOMException("The operation was aborted.", "AbortError");
}

function parseJsonObject(body: Uint8Array): Record<string, unknown> {
  const parsed = JSON.parse(decodeText(body)) as unknown;
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("Expected JSON object frame.");
  }
  return parsed as Record<string, unknown>;
}

/** Normalizes any Fetch BodyInit (including Request bodies, Blobs, FormData, Streams) for streaming. */
function extractRequestParts(
  input: RequestInfo | URL,
  init?: RequestInit,
): {
  method: string;
  headers: [string, string][];
  bodyStream: ReadableStream<Uint8Array> | null;
  bodyBytes: Uint8Array<ArrayBuffer> | null;
  signal: AbortSignal | null;
} {
  const request = input instanceof Request ? input : null;
  const method = (init?.method ?? request?.method ?? "GET").toUpperCase();
  const headers = new Headers(init?.headers ?? request?.headers);
  const signal = init?.signal ?? request?.signal ?? null;

  const rawBody = init?.body !== undefined ? init.body : !/^(GET|HEAD)$/.test(method) ? request?.body ?? null : null;
  let bodyStream: ReadableStream<Uint8Array> | null = null;
  let bodyBytes: Uint8Array<ArrayBuffer> | null = null;

  if (rawBody !== null && rawBody !== undefined) {
    if (typeof rawBody === "string") {
      if (!headers.has("content-type")) headers.set("content-type", "text/plain;charset=UTF-8");
      bodyBytes = encodeText(rawBody);
    } else if (rawBody instanceof URLSearchParams) {
      if (!headers.has("content-type")) headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
      bodyBytes = encodeText(rawBody.toString());
    } else if (rawBody instanceof ArrayBuffer) {
      bodyBytes = asBuffer(new Uint8Array(rawBody));
    } else if (ArrayBuffer.isView(rawBody)) {
      bodyBytes = asBuffer(new Uint8Array(rawBody.buffer, rawBody.byteOffset, rawBody.byteLength));
    } else if (typeof Blob !== "undefined" && rawBody instanceof Blob) {
      if (rawBody.type && !headers.has("content-type")) headers.set("content-type", rawBody.type);
      bodyStream = rawBody.stream();
    } else if (typeof FormData !== "undefined" && rawBody instanceof FormData) {
      const encoded = new Request("http://localhost", { method: "POST", body: rawBody });
      const ct = encoded.headers.get("content-type");
      if (ct && !headers.has("content-type")) headers.set("content-type", ct);
      bodyStream = encoded.body;
    } else if (typeof ReadableStream !== "undefined" && rawBody instanceof ReadableStream) {
      bodyStream = rawBody as ReadableStream<Uint8Array>;
    } else {
      bodyBytes = encodeText(String(rawBody));
    }
  }

  return {
    method,
    headers: [...headers.entries()],
    bodyStream,
    bodyBytes,
    signal,
  };
}

/**
 * WebSocket implementation backed by one stream of an encrypted `LinkMux`.
 * Reuses `VirtualWebSocket` from `daemonTransport.ts` so event dispatch, readyState constants and
 * `binaryType` match the Tailscale ticketed socket surface.
 */
class LinkWebSocket extends VirtualWebSocket {
  private state: number = VirtualWebSocket.CONNECTING;
  private negotiatedProtocol = "";
  private buffered = 0;
  private sendChain: Promise<void> = Promise.resolve();
  private closeSent = false;

  constructor(
    url: string,
    private readonly handlers: {
      sendFrame: (kind: number, bytes: Uint8Array<ArrayBuffer>, onSent: (n: number) => void) => Promise<void>;
      sendClose: (code: number, reason: string) => void;
      cancel: (why: string) => void;
    },
  ) {
    super(url);
  }

  get readyState(): number {
    return this.state;
  }
  get bufferedAmount(): number {
    return this.buffered;
  }
  get extensions(): string {
    return "";
  }
  get protocol(): string {
    return this.negotiatedProtocol;
  }

  send(data: Parameters<WebSocket["send"]>[0]): void {
    if (this.state === this.CONNECTING) {
      throw new DOMException("Still in CONNECTING state.", "InvalidStateError");
    }
    if (this.state !== this.OPEN) return;

    if (typeof data === "string") {
      const bytes = encodeText(data);
      this.queueOutbound(FRAME_WS_TEXT, bytes);
    } else if (data instanceof ArrayBuffer) {
      this.queueOutbound(FRAME_WS_BINARY, asBuffer(new Uint8Array(data)));
    } else if (ArrayBuffer.isView(data)) {
      this.queueOutbound(FRAME_WS_BINARY, asBuffer(new Uint8Array(data.buffer, data.byteOffset, data.byteLength)));
    } else if (typeof Blob !== "undefined" && data instanceof Blob) {
      this.buffered += data.size;
      const blob = data;
      this.sendChain = this.sendChain.then(async () => {
        if (this.state !== this.OPEN) {
          this.buffered = Math.max(0, this.buffered - blob.size);
          return;
        }
        const bytes = new Uint8Array(await blob.arrayBuffer());
        await this.handlers.sendFrame(FRAME_WS_BINARY, bytes, (n) => {
          this.buffered = Math.max(0, this.buffered - n);
        });
      }).catch(() => {
        // Session or stream errors close the socket separately.
      });
    } else {
      this.queueOutbound(FRAME_WS_TEXT, encodeText(String(data)));
    }
  }

  private queueOutbound(kind: number, bytes: Uint8Array<ArrayBuffer>): void {
    this.buffered += bytes.byteLength;
    this.sendChain = this.sendChain.then(async () => {
      if (this.state !== this.OPEN) {
        this.buffered = Math.max(0, this.buffered - bytes.byteLength);
        return;
      }
      await this.handlers.sendFrame(kind, bytes, (n) => {
        this.buffered = Math.max(0, this.buffered - n);
      });
    }).catch(() => {
      // Session or stream errors close the socket separately.
    });
  }

  close(code?: number, reason?: string): void {
    this.validateCloseArgs(code, reason);
    if (this.state === this.CLOSING || this.state === this.CLOSED) return;
    if (this.state === this.CONNECTING) {
      this.state = this.CLOSED;
      this.handlers.cancel("closed");
      queueMicrotask(() => this.emit(new CloseEvent("close", { code: 1006, reason: "", wasClean: false })));
      return;
    }
    this.state = this.CLOSING;
    const closeCode = code ?? 1000;
    const closeReason = reason ?? "";
    this.sendChain = this.sendChain.then(() => {
      if (this.closeSent) return;
      this.closeSent = true;
      this.handlers.sendClose(closeCode, closeReason);
    }).catch(() => {});
  }

  /** Called by the mux when `21` arrives from the host. */
  handleOpened(protocol: string): void {
    if (this.state !== this.CONNECTING) return;
    this.negotiatedProtocol = protocol;
    this.state = this.OPEN;
    this.emit(new Event("open"));
  }

  /** Called by the mux when a complete text (`22`) or binary (`23`) message is ready. */
  handleMessage(kind: number, fullBytes: Uint8Array<ArrayBuffer>): void {
    if (this.state !== this.OPEN && this.state !== this.CLOSING) return;
    let origin = "";
    try {
      origin = new URL(this.url).origin;
    } catch {
      origin = "";
    }
    const data: string | ArrayBuffer | Blob =
      kind === FRAME_WS_TEXT
        ? decodeText(fullBytes)
        : this.binaryType === "arraybuffer"
          ? fullBytes.buffer.slice(fullBytes.byteOffset, fullBytes.byteOffset + fullBytes.byteLength)
          : new Blob([fullBytes]);
    this.emit(new MessageEvent("message", { data, origin }));
  }

  /** Called by the mux when `24` arrives from the host. */
  handleRemoteClose(code: number, reason: string): void {
    if (this.state === this.CLOSED) return;
    if (this.state === this.OPEN && !this.closeSent) {
      this.closeSent = true;
      this.handlers.sendClose(code, reason);
    }
    this.state = this.CLOSED;
    this.buffered = 0;
    const wasClean = code !== 1005 && code !== 1006;
    this.emit(new CloseEvent("close", { code, reason, wasClean }));
  }

  /** Called when the stream is cancelled (`14`), rejected before open, or the link drops. */
  handleAbort(emitError: boolean, code = 1006, reason = ""): void {
    if (this.state === this.CLOSED) return;
    this.state = this.CLOSED;
    this.buffered = 0;
    queueMicrotask(() => {
      if (emitError) this.emit(new Event("error"));
      this.emit(new CloseEvent("close", { code, reason, wasClean: false }));
    });
  }
}

export class LinkMux {
  private readonly cipher: LinkCipher;
  private readonly sendEncryptedPayload: (payload: Uint8Array<ArrayBuffer>) => void;
  private readonly onStateChange?: (state: HostControlState) => void;
  private readonly onFatalError?: (error: Error) => void;

  private readonly streams = new Map<number, StreamState>();
  private nextStreamId = 1;
  private connSendCredit = CONNECTION_INITIAL_CREDIT;
  private connRecvCredit = CONNECTION_INITIAL_CREDIT;
  private connRecvPendingCredit = 0;

  // Encrypt/send and decrypt/receive chains guarantee counters stay strictly FIFO across async crypto calls.
  private sendQueue: Promise<void> = Promise.resolve();
  private recvQueue: Promise<void> = Promise.resolve();

  private hostAllowed = false;
  private hostName: string;
  private guestConfirmed: boolean;
  private closed = false;
  private closeReason: Error | null = null;

  constructor(options: LinkMuxOptions) {
    this.cipher = options.cipher;
    this.sendEncryptedPayload = options.sendEncryptedPayload;
    this.onStateChange = options.onStateChange;
    this.onFatalError = options.onFatalError;
    this.hostName = options.initialHostName;
    this.guestConfirmed = options.alreadyPinned;

    // Immediately identify this browser on stream 0 so the computer knows what name to show.
    this.enqueueFrame(FRAME_CONTROL, 0, encodeText(JSON.stringify({ t: "about", name: options.deviceName })));
  }

  /** True only after BOTH the computer allowed this browser AND the person confirmed the match (or pinned earlier). */
  get isReady(): boolean {
    return !this.closed && this.hostAllowed && this.guestConfirmed;
  }

  get isHostAllowed(): boolean {
    return this.hostAllowed;
  }

  get isGuestConfirmed(): boolean {
    return this.guestConfirmed;
  }

  get isClosed(): boolean {
    return this.closed;
  }

  get currentHostName(): string {
    return this.hostName;
  }

  get openStreamCount(): number {
    return this.streams.size;
  }

  /** Called when the user clicks "The numbers match" on the page. */
  confirmGuest(): void {
    this.guestConfirmed = true;
  }

  /** Resets guest confirmation if the host reports this browser is no longer allowed. */
  resetGuestConfirmation(): void {
    this.guestConfirmed = false;
  }

  /** Feeds an inbound encrypted payload (`05 || ...`) from the relay into the mux. */
  receiveEncrypted(payload: Uint8Array): Promise<void> {
    const snapshot = asBuffer(payload);
    this.recvQueue = this.recvQueue.then(async () => {
      if (this.closed) return;
      let plain: Uint8Array<ArrayBuffer>;
      try {
        plain = await this.cipher.decrypt(snapshot);
      } catch {
        this.failSession(new Error("Encrypted link frame failed integrity check."));
        return;
      }
      try {
        this.handleFrame(decodeMuxFrame(plain));
      } catch (error) {
        this.failSession(error instanceof Error ? error : new Error(String(error)));
      }
    });
    return this.recvQueue;
  }

  /** Closes the mux and fails all active fetches and tunneled WebSockets. */
  close(error: Error = new Error("Link connection closed.")): void {
    if (this.closed) return;
    this.closed = true;
    this.closeReason = error;
    for (const stream of this.streams.values()) {
      this.wakeCreditWaiters(stream, error);
      if (stream.type === "http") {
        stream.cancelled = true;
        stream.signalCleanup?.();
        stream.abortController.abort(error);
        if (!stream.headResolved) {
          stream.headResolved = true;
          stream.rejectHead(new TypeError("Failed to fetch"));
        } else if (stream.controller && !stream.controllerClosed) {
          stream.controllerClosed = true;
          try {
            // What a browser says when a connection breaks in the middle of an answer.
            stream.controller.error(new TypeError("Failed to fetch"));
          } catch {
            // Stream may already be errored or cancelled.
          }
        }
      } else {
        stream.socket.handleAbort(false, 1006, "");
      }
    }
    this.streams.clear();
  }

  /** Executes an HTTP request over one encrypted mux stream with streaming request and response bodies. */
  fetch(path: string, input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
    if (!path.startsWith("/api/")) {
      return Promise.reject(new Error("Only /api/ paths are sent over NorfBay link."));
    }
    if (!this.isReady) {
      return Promise.reject(new TypeError("Failed to fetch"));
    }
    const { method, headers, bodyStream, bodyBytes, signal } = extractRequestParts(input, init);
    if (signal?.aborted) {
      return Promise.reject(abortError(signal));
    }
    const streamId = this.allocateStreamId();
    if (streamId === null) {
      return Promise.reject(new Error("Too many open requests on this link."));
    }

    const hasBody = bodyStream !== null || (bodyBytes !== null && bodyBytes.byteLength > 0);
    return new Promise<Response>((resolveHead, rejectHead) => {
      const httpStream: HttpStreamState = {
        type: "http",
        id: streamId,
        sendCredit: STREAM_INITIAL_CREDIT,
        recvCredit: STREAM_INITIAL_CREDIT,
        recvPendingCredit: 0,
        creditWaiters: [],
        headResolved: false,
        nullBody: method === "HEAD",
        recvEnded: false,
        cancelled: false,
        resolveHead,
        rejectHead,
        controller: null,
        controllerClosed: false,
        queue: [],
        queuedBytes: 0,
        abortController: new AbortController(),
        signalCleanup: null,
      };
      this.streams.set(streamId, httpStream);

      if (signal) {
        const onAbort = () => {
          const err = abortError(signal);
          this.abortHttpStream(httpStream, "aborted", err);
        };
        signal.addEventListener("abort", onAbort, { once: true });
        httpStream.signalCleanup = () => signal.removeEventListener("abort", onAbort);
      }

      this.enqueueFrame(
        FRAME_HTTP_REQUEST,
        streamId,
        encodeText(JSON.stringify({ method, path, headers, body: hasBody })),
      );

      if (hasBody) {
        void this.pumpHttpRequestBody(httpStream, bodyStream, bodyBytes);
      }
    });
  }

  /** Opens a tunneled WebSocket over one encrypted mux stream. */
  openWebSocket(url: string, path: string, protocols?: string | string[]): WebSocket {
    const normalized =
      protocols === undefined ? [] : typeof protocols === "string" ? [protocols] : [...protocols];

    let streamRef: WsStreamState | null = null;
    const socket = new LinkWebSocket(url, {
      sendFrame: async (kind, bytes, onSent) => {
        if (!streamRef || this.closed) return;
        await this.sendWsMessageFrames(streamRef, kind, bytes, onSent);
      },
      sendClose: (code, reason) => {
        if (!streamRef || this.closed) return;
        this.enqueueFrame(FRAME_WS_CLOSE, streamRef.id, encodeText(JSON.stringify({ code, reason })));
      },
      cancel: (why) => {
        if (!streamRef) return;
        this.cancelWsStream(streamRef, why);
      },
    });

    if (!path.startsWith("/api/") || !this.isReady) {
      socket.handleAbort(true, 1006, "");
      return socket;
    }

    const streamId = this.allocateStreamId();
    if (streamId === null) {
      socket.handleAbort(true, 1006, "");
      return socket;
    }

    streamRef = {
      type: "ws",
      id: streamId,
      sendCredit: STREAM_INITIAL_CREDIT,
      recvCredit: STREAM_INITIAL_CREDIT,
      recvPendingCredit: 0,
      creditWaiters: [],
      socket,
      fragKind: null,
      frags: [],
      fragBytes: 0,
    };
    this.streams.set(streamId, streamRef);

    this.enqueueFrame(FRAME_WS_OPEN, streamId, encodeText(JSON.stringify({ path, protocols: normalized })));
    return socket;
  }

  private failSession(error: Error): void {
    if (this.closed) return;
    this.close(error);
    this.onFatalError?.(error);
  }

  private allocateStreamId(): number | null {
    if (this.streams.size >= MAX_OPEN_STREAMS) return null;
    for (let tries = 0; tries < 0xffffffff; tries++) {
      const id = this.nextStreamId;
      this.nextStreamId = this.nextStreamId >= 0xfffffffe ? 1 : this.nextStreamId + 1;
      if (!this.streams.has(id)) return id;
    }
    return null;
  }

  private enqueueFrame(kind: number, stream: number, body: Uint8Array = EMPTY): Promise<void> {
    if (this.closed) return Promise.resolve();
    const frame = encodeMuxFrame(kind, stream, body);
    this.sendQueue = this.sendQueue.then(async () => {
      if (this.closed) return;
      try {
        const encrypted = await this.cipher.encrypt(frame);
        if (!this.closed) this.sendEncryptedPayload(encrypted);
      } catch (error) {
        this.failSession(error instanceof Error ? error : new Error(String(error)));
      }
    });
    return this.sendQueue;
  }

  private waitForSendCredit(stream: StreamState, minNeeded: number): Promise<void> {
    if (this.closed) return Promise.reject(this.closeReason ?? new Error("Link closed."));
    if (stream.type === "http" && stream.cancelled) return Promise.reject(abortError());
    if (stream.sendCredit >= minNeeded && this.connSendCredit >= minNeeded) {
      return Promise.resolve();
    }
    return new Promise<void>((resolve, reject) => {
      stream.creditWaiters.push({ resolve, reject });
    });
  }

  private wakeCreditWaiters(stream: StreamState, error?: Error): void {
    const waiters = stream.creditWaiters.splice(0);
    for (const waiter of waiters) {
      if (error) waiter.reject(error);
      else waiter.resolve();
    }
  }

  private wakeAllCreditWaiters(): void {
    for (const stream of this.streams.values()) {
      if (stream.sendCredit > 0 && this.connSendCredit > 0) {
        this.wakeCreditWaiters(stream);
      }
    }
  }

  private async sendHttpBodyBytes(stream: HttpStreamState, bytes: Uint8Array): Promise<void> {
    let offset = 0;
    while (offset < bytes.byteLength) {
      if (this.closed || stream.cancelled) throw abortError();
      const allowed = Math.min(MAX_CHUNK_BYTES, bytes.byteLength - offset, stream.sendCredit, this.connSendCredit);
      if (allowed <= 0) {
        await this.waitForSendCredit(stream, 1);
        continue;
      }
      const chunk = bytes.subarray(offset, offset + allowed);
      stream.sendCredit -= chunk.byteLength;
      this.connSendCredit -= chunk.byteLength;
      offset += chunk.byteLength;
      await this.enqueueFrame(FRAME_HTTP_BODY, stream.id, chunk);
    }
  }

  private async pumpHttpRequestBody(
    stream: HttpStreamState,
    bodyStream: ReadableStream<Uint8Array> | null,
    bodyBytes: Uint8Array<ArrayBuffer> | null,
  ): Promise<void> {
    try {
      if (bodyBytes) {
        await this.sendHttpBodyBytes(stream, bodyBytes);
      } else if (bodyStream) {
        const reader = bodyStream.getReader();
        const stopReading = () => void reader.cancel().catch(() => {});
        stream.abortController.signal.addEventListener("abort", stopReading, { once: true });
        try {
          for (;;) {
            if (this.closed || stream.cancelled) return;
            const { done, value } = await reader.read();
            if (done) break;
            if (value && value.byteLength > 0) {
              await this.sendHttpBodyBytes(stream, value);
            }
          }
        } finally {
          stream.abortController.signal.removeEventListener("abort", stopReading);
          reader.releaseLock();
        }
      }
      if (!this.closed && !stream.cancelled) {
        await this.enqueueFrame(FRAME_HTTP_END, stream.id);
      }
    } catch {
      if (!this.closed && !stream.cancelled) {
        this.abortHttpStream(stream, "body_error", new TypeError("Failed to fetch"));
      }
    }
  }

  private async sendWsMessageFrames(
    stream: WsStreamState,
    kind: number,
    bytes: Uint8Array<ArrayBuffer>,
    onSent: (sentBytes: number) => void,
  ): Promise<void> {
    // An empty WebSocket message still sends one frame with the 1-byte `more = 0` header, which needs no credit.
    if (bytes.byteLength === 0) {
      await this.enqueueFrame(kind, stream.id, new Uint8Array([0]));
      return;
    }

    let offset = 0;
    while (offset < bytes.byteLength) {
      if (this.closed || !this.streams.has(stream.id)) return;
      // Credit counts the message itself, without the flag byte before each piece.
      const maxData = Math.min(MAX_CHUNK_BYTES, bytes.byteLength - offset, stream.sendCredit, this.connSendCredit);
      if (maxData <= 0) {
        await this.waitForSendCredit(stream, 1);
        continue;
      }
      const more = offset + maxData < bytes.byteLength ? 1 : 0;
      const body = new Uint8Array(1 + maxData);
      body[0] = more;
      body.set(bytes.subarray(offset, offset + maxData), 1);
      stream.sendCredit -= maxData;
      this.connSendCredit -= maxData;
      offset += maxData;
      await this.enqueueFrame(kind, stream.id, body);
      onSent(maxData);
    }
  }

  private chargeRecvCredit(stream: StreamState, bodyLen: number): boolean {
    if (bodyLen > stream.recvCredit || bodyLen > this.connRecvCredit) {
      this.failSession(new Error("Remote peer exceeded flow-control credit."));
      return false;
    }
    stream.recvCredit -= bodyLen;
    this.connRecvCredit -= bodyLen;
    return true;
  }

  private markRecvConsumed(stream: StreamState | null, bytes: number): void {
    if (bytes <= 0 || this.closed) return;
    if (stream) {
      stream.recvPendingCredit += bytes;
      const openForRecv = stream.type === "ws" || (!stream.recvEnded && !stream.cancelled);
      if (
        openForRecv &&
        this.streams.has(stream.id) &&
        (stream.recvPendingCredit >= STREAM_CREDIT_REPLENISH_AT ||
          (stream.recvCredit <= STREAM_INITIAL_CREDIT / 2 && stream.recvPendingCredit > 0))
      ) {
        const give = stream.recvPendingCredit;
        stream.recvPendingCredit = 0;
        stream.recvCredit += give;
        void this.enqueueFrame(FRAME_CREDIT, stream.id, encodeCreditBody(give));
      }
    }

    this.connRecvPendingCredit += bytes;
    if (
      this.connRecvPendingCredit >= CONNECTION_CREDIT_REPLENISH_AT ||
      (this.connRecvCredit <= CONNECTION_INITIAL_CREDIT / 2 && this.connRecvPendingCredit > 0)
    ) {
      const give = this.connRecvPendingCredit;
      this.connRecvPendingCredit = 0;
      this.connRecvCredit += give;
      void this.enqueueFrame(FRAME_CREDIT, 0, encodeCreditBody(give));
    }
  }

  private handleFrame(frame: MuxFrame): void {
    if (frame.stream === 0) {
      if (frame.kind === FRAME_CONTROL) {
        const msg = parseJsonObject(frame.body);
        if (msg.t === "state" && typeof msg.allowed === "boolean") {
          this.hostAllowed = msg.allowed;
          if (typeof msg.name === "string" && msg.name.trim()) this.hostName = msg.name.trim();
          this.onStateChange?.({ allowed: this.hostAllowed, name: this.hostName });
        }
        return;
      }
      if (frame.kind === FRAME_CREDIT) {
        const amount = decodeCreditBody(frame.body);
        if (amount === 0 || this.connSendCredit + amount > Number.MAX_SAFE_INTEGER) {
          throw new Error("Invalid connection credit update.");
        }
        this.connSendCredit += amount;
        this.wakeAllCreditWaiters();
        return;
      }
      throw new Error(`Unexpected frame kind ${frame.kind} on stream 0.`);
    }

    const stream = this.streams.get(frame.stream);
    if (!stream) {
      // Credit or cancel frames may arrive after we already closed/cancelled a stream locally.
      if (frame.kind === FRAME_CREDIT || frame.kind === FRAME_CANCEL || frame.kind === FRAME_HTTP_END || frame.kind === FRAME_WS_CLOSE) {
        return;
      }
      // Data arriving for an unknown stream still consumes connection credit unless rejected; close cleanly.
      if (frame.kind === FRAME_HTTP_BODY || frame.kind === FRAME_WS_TEXT || frame.kind === FRAME_WS_BINARY) {
        const size = Math.max(0, frame.body.byteLength - (frame.kind === FRAME_HTTP_BODY ? 0 : 1));
        if (size > this.connRecvCredit) {
          throw new Error("Remote peer exceeded connection credit.");
        }
        this.connRecvCredit -= size;
        this.markRecvConsumed(null, size);
      }
      return;
    }

    if (frame.kind === FRAME_CREDIT) {
      const amount = decodeCreditBody(frame.body);
      if (amount === 0 || stream.sendCredit + amount > Number.MAX_SAFE_INTEGER) {
        throw new Error("Invalid stream credit update.");
      }
      stream.sendCredit += amount;
      if (this.connSendCredit > 0) this.wakeCreditWaiters(stream);
      return;
    }

    if (stream.type === "http") {
      this.handleHttpFrame(stream, frame);
    } else {
      this.handleWsFrame(stream, frame);
    }
  }

  private handleHttpFrame(stream: HttpStreamState, frame: MuxFrame): void {
    if (frame.kind === FRAME_HTTP_RESPONSE) {
      if (stream.headResolved) throw new Error("Duplicate HTTP response head.");
      const msg = parseJsonObject(frame.body);
      const status = typeof msg.status === "number" && Number.isInteger(msg.status) && msg.status >= 100 && msg.status <= 599 ? msg.status : 0;
      if (!status) throw new Error("Invalid HTTP response status.");
      const headers = new Headers();
      if (Array.isArray(msg.headers)) {
        for (const pair of msg.headers) {
          if (Array.isArray(pair) && pair.length === 2 && typeof pair[0] === "string" && typeof pair[1] === "string") {
            try {
              headers.append(pair[0], pair[1]);
            } catch {
              // Skip any non-Fetch-compatible header names rather than failing the response.
            }
          }
        }
      }
      stream.headResolved = true;
      stream.nullBody = stream.nullBody || NULL_BODY_STATUSES.has(status);
      if (stream.nullBody) {
        stream.resolveHead(new Response(null, { status, headers }));
        return;
      }

      const body = new ReadableStream<Uint8Array>({
        start: (controller) => {
          stream.controller = controller;
          this.drainHttpQueue(stream);
        },
        pull: () => {
          this.drainHttpQueue(stream);
        },
        cancel: () => {
          this.abortHttpStream(stream, "cancelled", abortError());
        },
      });
      stream.resolveHead(new Response(body, { status, headers }));
      return;
    }

    if (frame.kind === FRAME_HTTP_BODY) {
      if (!stream.headResolved) throw new Error("HTTP body arrived before response head.");
      if (frame.body.byteLength > MAX_CHUNK_BYTES) throw new Error("HTTP body chunk exceeds 64 KiB.");
      if (!this.chargeRecvCredit(stream, frame.body.byteLength)) return;
      if (stream.nullBody || stream.cancelled) {
        this.markRecvConsumed(stream, frame.body.byteLength);
        return;
      }
      const chunk = asBuffer(frame.body);
      if (stream.controller && !stream.controllerClosed && stream.queue.length === 0 && (stream.controller.desiredSize ?? 0) > 0) {
        stream.controller.enqueue(chunk);
        this.markRecvConsumed(stream, chunk.byteLength);
      } else {
        stream.queue.push(chunk);
        stream.queuedBytes += chunk.byteLength;
      }
      return;
    }

    if (frame.kind === FRAME_HTTP_END) {
      stream.recvEnded = true;
      if (stream.nullBody) {
        this.finishHttpStream(stream);
      } else {
        this.drainHttpQueue(stream);
      }
      return;
    }

    if (frame.kind === FRAME_CANCEL) {
      let why = "Request cancelled.";
      try {
        const msg = parseJsonObject(frame.body);
        if (typeof msg.why === "string" && msg.why) why = msg.why;
      } catch {
        // Keep default message.
      }
      this.remoteCancelHttpStream(stream, new Error(why));
      return;
    }

    throw new Error(`Unexpected frame kind ${frame.kind} on HTTP stream.`);
  }

  private drainHttpQueue(stream: HttpStreamState): void {
    const controller = stream.controller;
    if (!controller || stream.controllerClosed || stream.cancelled) return;
    while (stream.queue.length > 0 && (controller.desiredSize ?? 0) > 0) {
      const next = stream.queue.shift()!;
      stream.queuedBytes -= next.byteLength;
      controller.enqueue(next);
      this.markRecvConsumed(stream, next.byteLength);
    }
    if (stream.recvEnded && stream.queue.length === 0 && !stream.controllerClosed) {
      stream.controllerClosed = true;
      controller.close();
      this.finishHttpStream(stream);
    }
  }

  private finishHttpStream(stream: HttpStreamState): void {
    stream.signalCleanup?.();
    stream.signalCleanup = null;
    this.streams.delete(stream.id);
    if (stream.queuedBytes > 0) {
      const release = stream.queuedBytes;
      stream.queuedBytes = 0;
      stream.queue.length = 0;
      this.markRecvConsumed(null, release);
    }
  }

  private abortHttpStream(stream: HttpStreamState, why: string, error: Error): void {
    if (stream.cancelled) return;
    stream.cancelled = true;
    stream.signalCleanup?.();
    stream.signalCleanup = null;
    stream.abortController.abort(error);
    this.wakeCreditWaiters(stream, error);
    const wasOpen = this.streams.delete(stream.id);
    if (stream.queuedBytes > 0) {
      const release = stream.queuedBytes;
      stream.queuedBytes = 0;
      stream.queue.length = 0;
      this.markRecvConsumed(null, release);
    }
    if (!stream.headResolved) {
      stream.headResolved = true;
      stream.rejectHead(error);
    } else if (stream.controller && !stream.controllerClosed) {
      stream.controllerClosed = true;
      try {
        stream.controller.error(error);
      } catch {
        // Stream may already be cancelled by consumer.
      }
    }
    if (wasOpen && !this.closed && !stream.recvEnded) {
      void this.enqueueFrame(FRAME_CANCEL, stream.id, encodeText(JSON.stringify({ why })));
    }
  }

  private remoteCancelHttpStream(stream: HttpStreamState, error: Error): void {
    if (stream.cancelled) return;
    stream.cancelled = true;
    stream.signalCleanup?.();
    stream.signalCleanup = null;
    stream.abortController.abort(error);
    this.wakeCreditWaiters(stream, error);
    this.streams.delete(stream.id);
    if (stream.queuedBytes > 0) {
      const release = stream.queuedBytes;
      stream.queuedBytes = 0;
      stream.queue.length = 0;
      this.markRecvConsumed(null, release);
    }
    if (!stream.headResolved) {
      stream.headResolved = true;
      stream.rejectHead(error);
    } else if (stream.controller && !stream.controllerClosed) {
      stream.controllerClosed = true;
      try {
        stream.controller.error(new TypeError("Failed to fetch"));
      } catch {
        // Ignore if already closed.
      }
    }
  }

  private handleWsFrame(stream: WsStreamState, frame: MuxFrame): void {
    if (frame.kind === FRAME_WS_OPENED) {
      const msg = parseJsonObject(frame.body);
      const protocol = typeof msg.protocol === "string" ? msg.protocol : "";
      stream.socket.handleOpened(protocol);
      return;
    }

    if (frame.kind === FRAME_WS_TEXT || frame.kind === FRAME_WS_BINARY) {
      if (frame.body.byteLength < 1 || frame.body.byteLength > 1 + MAX_CHUNK_BYTES) {
        throw new Error("Invalid WebSocket fragment size.");
      }
      const more = frame.body[0];
      if (more !== 0 && more !== 1) {
        throw new Error("Invalid WebSocket continuation flag.");
      }
      const size = frame.body.byteLength - 1;
      if (!this.chargeRecvCredit(stream, size)) return;
      this.markRecvConsumed(stream, size);

      if (stream.fragKind !== null && stream.fragKind !== frame.kind) {
        throw new Error("Mixed text and binary WebSocket fragments.");
      }
      const chunk = asBuffer(frame.body.subarray(1));
      if (stream.fragBytes + chunk.byteLength > MAX_WS_MESSAGE_BYTES) {
        throw new Error("WebSocket message exceeds size limit.");
      }

      if (more === 1) {
        stream.fragKind = frame.kind;
        stream.frags.push(chunk);
        stream.fragBytes += chunk.byteLength;
        return;
      }

      const full = stream.frags.length > 0 ? concatBytes(...stream.frags, chunk) : chunk;
      stream.fragKind = null;
      stream.frags = [];
      stream.fragBytes = 0;
      stream.socket.handleMessage(frame.kind, full);
      return;
    }

    if (frame.kind === FRAME_WS_CLOSE) {
      let code = 1000;
      let reason = "";
      try {
        const msg = parseJsonObject(frame.body);
        if (typeof msg.code === "number" && Number.isInteger(msg.code)) code = msg.code;
        if (typeof msg.reason === "string") reason = msg.reason;
      } catch {
        // Use clean defaults.
      }
      this.streams.delete(stream.id);
      this.wakeCreditWaiters(stream, new Error("WebSocket closed."));
      stream.socket.handleRemoteClose(code, reason);
      return;
    }

    if (frame.kind === FRAME_CANCEL) {
      this.streams.delete(stream.id);
      this.wakeCreditWaiters(stream, new Error("WebSocket cancelled."));
      stream.socket.handleAbort(true, 1006, "");
      return;
    }

    throw new Error(`Unexpected frame kind ${frame.kind} on WebSocket stream.`);
  }

  private cancelWsStream(stream: WsStreamState, why: string): void {
    const wasOpen = this.streams.delete(stream.id);
    this.wakeCreditWaiters(stream, new Error(why));
    if (wasOpen && !this.closed) {
      void this.enqueueFrame(FRAME_CANCEL, stream.id, encodeText(JSON.stringify({ why })));
    }
  }
}
