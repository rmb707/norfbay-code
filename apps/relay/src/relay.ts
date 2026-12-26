import { DurableObject } from "cloudflare:workers";
import type { Env } from "./env";

export const SUBPROTOCOL = "nb-link.1";

export const CLOSE_BAD_MESSAGE = 4400;
export const CLOSE_TOKEN = 4401;
export const CLOSE_TRY_LATER = 1013;
export const CLOSE_ORIGIN = 4403;
export const CLOSE_NO_HELLO = 4408;
export const CLOSE_REPLACED = 4409;
export const CLOSE_TOO_MANY = 4429;

export const MAX_MESSAGE_BYTES = 128 * 1024;
export const MAX_HOSTS = 10;
export const MAX_GUESTS = 20;
export const MAX_SESSIONS = 40;
export const HELLO_TIMEOUT_MS = 10_000;
const MAX_HOST_NAME_CHARS = 60;
const SESSION_ID_BYTES = 16;

const HOST_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;
const SESSION_HEX_RE = /^[0-9a-f]{32}$/;
const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;
const textEncoder = new TextEncoder();

interface HostAttachment {
  r: "h";
  e: number;
  d: number | null;
  i: string | null;
  n: string | null;
  // Packed 16-byte session IDs keep attachments under 1 KiB even at 40 sessions.
  s: Uint8Array;
}

interface GuestAttachment {
  r: "g";
  e: number;
  s: Uint8Array;
}

interface ClosedAttachment {
  r: "x";
  e: number;
  s: Uint8Array;
}

export type SocketAttachment = HostAttachment | GuestAttachment | ClosedAttachment;

interface SessionPair {
  host: WebSocket | null;
  guest: WebSocket | null;
}

export class AccountRelay extends DurableObject<Env> {
  private readonly hostsById = new Map<string, WebSocket>();
  private readonly sessions = new Map<string, SessionPair>();
  private cachedAlarmMs: number | null | undefined = undefined;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    this.rehydrate();
  }

  async fetch(request: Request): Promise<Response> {
    const role = request.headers.get("x-relay-role");
    const expRaw = request.headers.get("x-relay-exp");
    const expMs = expRaw ? Number(expRaw) : Number.NaN;
    if ((role !== "host" && role !== "guest") || !Number.isFinite(expMs)) {
      return new Response("Bad Request", { status: 400 });
    }

    const now = Date.now();
    if (expMs <= now) {
      return new Response("Unauthorized", { status: 401 });
    }

    let hostCount = 0;
    let guestCount = 0;
    for (const ws of this.ctx.getWebSockets()) {
      const att = this.readAttachment(ws);
      if (!att || att.r === "x") continue;
      if (att.r === "h") hostCount++;
      else guestCount++;
    }

    if (role === "host" && hostCount >= MAX_HOSTS) {
      return new Response("Too Many Requests", { status: 429 });
    }
    if (role === "guest" && guestCount >= MAX_GUESTS) {
      return new Response("Too Many Requests", { status: 429 });
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    this.ctx.acceptWebSocket(server);

    if (role === "host") {
      const att: HostAttachment = {
        r: "h",
        e: expMs,
        d: now + HELLO_TIMEOUT_MS,
        i: null,
        n: null,
        s: new Uint8Array(0),
      };
      server.serializeAttachment(att);
    } else {
      const att: GuestAttachment = {
        r: "g",
        e: expMs,
        s: new Uint8Array(0),
      };
      server.serializeAttachment(att);
      this.safeSend(server, this.hostsPayload());
    }

    await this.syncAlarm();

    return new Response(null, {
      status: 101,
      webSocket: client,
      headers: { "Sec-WebSocket-Protocol": SUBPROTOCOL },
    });
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    const att = this.readAttachment(ws);
    if (!att || att.r === "x") {
      return;
    }

    const now = Date.now();
    if (now >= att.e) {
      this.detachSocket(ws, att, true);
      this.safeClose(ws, CLOSE_TOKEN, "token");
      await this.syncAlarm();
      return;
    }

    if (att.r === "h" && att.i === null && att.d !== null && now > att.d) {
      this.detachSocket(ws, att, false);
      this.safeClose(ws, CLOSE_NO_HELLO, "no hello");
      await this.syncAlarm();
      return;
    }

    if (typeof message !== "string") {
      await this.handleBinaryMessage(ws, att, message);
      return;
    }

    if (message.length > MAX_MESSAGE_BYTES || textEncoder.encode(message).byteLength > MAX_MESSAGE_BYTES) {
      await this.failBadMessage(ws, att);
      return;
    }

    const parsed = parseJsonObject(message);
    if (!parsed || typeof parsed.t !== "string") {
      await this.failBadMessage(ws, att);
      return;
    }

    if (att.r === "h" && att.i === null) {
      await this.handleHostHello(ws, att, parsed);
      return;
    }

    if (parsed.t === "open") {
      await this.handleGuestOpen(ws, att, parsed);
      return;
    }

    if (parsed.t === "close") {
      await this.handleSessionClose(ws, att, parsed);
      return;
    }

    await this.failBadMessage(ws, att);
  }

  async webSocketClose(ws: WebSocket, code: number, reason: string): Promise<void> {
    const att = this.readAttachment(ws);
    if (att && att.r !== "x") {
      this.detachSocket(ws, att, true);
      await this.syncAlarm();
    }
    this.completeCloseHandshake(ws, code, reason);
  }

  async webSocketError(ws: WebSocket): Promise<void> {
    const att = this.readAttachment(ws);
    if (att && att.r !== "x") {
      this.detachSocket(ws, att, true);
      await this.syncAlarm();
    }
    this.safeClose(ws, 1011, "");
  }

  async alarm(): Promise<void> {
    this.cachedAlarmMs = null;
    const now = Date.now();
    let hostsChanged = false;

    for (const ws of this.ctx.getWebSockets()) {
      const att = this.readAttachment(ws);
      if (!att || att.r === "x") continue;

      if (att.e <= now) {
        if (this.detachSocket(ws, att, false)) hostsChanged = true;
        this.safeClose(ws, CLOSE_TOKEN, "token");
      } else if (att.r === "h" && att.i === null && att.d !== null && att.d <= now) {
        this.detachSocket(ws, att, false);
        this.safeClose(ws, CLOSE_NO_HELLO, "no hello");
      }
    }

    if (hostsChanged) {
      this.broadcastHosts();
    }
    await this.syncAlarm();
  }

  private async handleHostHello(
    ws: WebSocket,
    att: HostAttachment,
    msg: Record<string, unknown>,
  ): Promise<void> {
    if (
      msg.t !== "hello" ||
      typeof msg.host !== "string" ||
      !HOST_ID_RE.test(msg.host) ||
      typeof msg.name !== "string" ||
      !isValidHostName(msg.name)
    ) {
      await this.failBadMessage(ws, att);
      return;
    }

    const hostId = msg.host;
    const hostName = msg.name;

    const existing = this.hostsById.get(hostId);
    if (existing && existing !== ws) {
      const prevAtt = this.readAttachment(existing);
      if (prevAtt && prevAtt.r === "h") {
        this.detachSocket(existing, prevAtt, false);
      }
      this.safeClose(existing, CLOSE_REPLACED, "replaced");
    }

    const nextAtt: HostAttachment = {
      r: "h",
      e: att.e,
      d: null,
      i: hostId,
      n: hostName,
      s: att.s,
    };
    ws.serializeAttachment(nextAtt);
    this.hostsById.set(hostId, ws);

    this.broadcastHosts();
    await this.syncAlarm();
  }

  private async handleGuestOpen(
    ws: WebSocket,
    att: HostAttachment | GuestAttachment,
    msg: Record<string, unknown>,
  ): Promise<void> {
    if (att.r !== "g" || typeof msg.host !== "string" || msg.host.length === 0 || msg.host.length > 64) {
      await this.failBadMessage(ws, att);
      return;
    }

    const hostWs = this.hostsById.get(msg.host);
    if (!hostWs) {
      this.safeSend(ws, JSON.stringify({ t: "error", code: "no_host" }));
      return;
    }
    const hostAtt = this.readAttachment(hostWs);
    if (!hostAtt || hostAtt.r !== "h" || hostAtt.i !== msg.host) {
      this.hostsById.delete(msg.host);
      this.safeSend(ws, JSON.stringify({ t: "error", code: "no_host" }));
      return;
    }

    if (this.sessions.size >= MAX_SESSIONS) {
      this.safeSend(ws, JSON.stringify({ t: "error", code: "too_many" }));
      return;
    }

    const sidBytes = new Uint8Array(SESSION_ID_BYTES);
    let sidHex = "";
    do {
      crypto.getRandomValues(sidBytes);
      sidHex = bytesToHex(sidBytes);
    } while (this.sessions.has(sidHex));

    const nextGuestAtt: GuestAttachment = { ...att, s: addSession(att.s, sidBytes) };
    const nextHostAtt: HostAttachment = { ...hostAtt, s: addSession(hostAtt.s, sidBytes) };
    ws.serializeAttachment(nextGuestAtt);
    hostWs.serializeAttachment(nextHostAtt);
    this.sessions.set(sidHex, { host: hostWs, guest: ws });

    // Notify the host first so it knows the session before the guest's handshake frame arrives.
    this.safeSend(hostWs, JSON.stringify({ t: "open", session: sidHex }));
    this.safeSend(ws, JSON.stringify({ t: "opened", session: sidHex, host: msg.host }));
  }

  private async handleSessionClose(
    ws: WebSocket,
    att: HostAttachment | GuestAttachment,
    msg: Record<string, unknown>,
  ): Promise<void> {
    if (typeof msg.session !== "string" || !SESSION_HEX_RE.test(msg.session)) {
      await this.failBadMessage(ws, att);
      return;
    }

    const sidHex = msg.session;
    const sidBytes = hexToBytes(sidHex);
    const nextSelfSessions = removeSession(att.s, sidBytes);
    if (!nextSelfSessions) {
      // Ignore close for a session this socket is not part of (simultaneous close or forged id).
      return;
    }

    ws.serializeAttachment({ ...att, s: nextSelfSessions });
    const pair = this.sessions.get(sidHex);
    this.sessions.delete(sidHex);

    const peer = att.r === "h" ? pair?.guest : pair?.host;
    if (peer) {
      const peerAtt = this.readAttachment(peer);
      if (peerAtt && peerAtt.r !== "x") {
        const nextPeerSessions = removeSession(peerAtt.s, sidBytes);
        if (nextPeerSessions) {
          peer.serializeAttachment({ ...peerAtt, s: nextPeerSessions });
        }
      }
      this.safeSend(peer, JSON.stringify({ t: "close", session: sidHex }));
    }
  }

  private async handleBinaryMessage(
    ws: WebSocket,
    att: HostAttachment | GuestAttachment,
    message: ArrayBuffer,
  ): Promise<void> {
    if (
      message.byteLength < SESSION_ID_BYTES ||
      message.byteLength > MAX_MESSAGE_BYTES ||
      (att.r === "h" && att.i === null)
    ) {
      this.detachSocket(ws, att, true);
      this.safeClose(ws, CLOSE_BAD_MESSAGE, "bad message");
      await this.syncAlarm();
      return;
    }

    // For a session the sender isn't part of, the message goes nowhere. It is usually one that was on its way
    // while the other side closed, and a computer's one socket carries all its devices.
    const sidBytes = new Uint8Array(message, 0, SESSION_ID_BYTES);
    if (!hasSession(att.s, sidBytes)) return;

    const sidHex = bytesToHex(sidBytes);
    const pair = this.sessions.get(sidHex);
    const peer = att.r === "h" ? pair?.guest : pair?.host;
    if (peer) this.safeSend(peer, message);
  }

  private async failBadMessage(
    ws: WebSocket,
    att: HostAttachment | GuestAttachment,
  ): Promise<void> {
    this.safeSend(ws, JSON.stringify({ t: "error", code: "bad_message" }));
    this.detachSocket(ws, att, true);
    this.safeClose(ws, CLOSE_BAD_MESSAGE, "bad message");
    await this.syncAlarm();
  }

  private detachSocket(
    ws: WebSocket,
    att: HostAttachment | GuestAttachment,
    broadcast: boolean,
  ): boolean {
    ws.serializeAttachment({ r: "x", e: 0, s: new Uint8Array(0) } satisfies ClosedAttachment);

    for (let offset = 0; offset + SESSION_ID_BYTES <= att.s.byteLength; offset += SESSION_ID_BYTES) {
      const sidBytes = att.s.subarray(offset, offset + SESSION_ID_BYTES);
      const sidHex = bytesToHex(sidBytes);
      const pair = this.sessions.get(sidHex);
      this.sessions.delete(sidHex);

      const peer = att.r === "h" ? pair?.guest : pair?.host;
      if (peer) {
        const peerAtt = this.readAttachment(peer);
        if (peerAtt && peerAtt.r !== "x") {
          const nextPeerSessions = removeSession(peerAtt.s, sidBytes);
          if (nextPeerSessions) {
            peer.serializeAttachment({ ...peerAtt, s: nextPeerSessions });
          }
        }
        this.safeSend(peer, JSON.stringify({ t: "close", session: sidHex }));
      }
    }

    let hostsChanged = false;
    if (att.r === "h" && att.i !== null && this.hostsById.get(att.i) === ws) {
      this.hostsById.delete(att.i);
      hostsChanged = true;
    }

    if (hostsChanged && broadcast) {
      this.broadcastHosts();
    }
    return hostsChanged;
  }

  private rehydrate(): void {
    this.hostsById.clear();
    this.sessions.clear();

    for (const ws of this.ctx.getWebSockets()) {
      const att = this.readAttachment(ws);
      if (!att || att.r === "x") continue;

      if (att.r === "h" && att.i !== null) {
        this.hostsById.set(att.i, ws);
      }

      for (let offset = 0; offset + SESSION_ID_BYTES <= att.s.byteLength; offset += SESSION_ID_BYTES) {
        const sidHex = bytesToHex(att.s.subarray(offset, offset + SESSION_ID_BYTES));
        let pair = this.sessions.get(sidHex);
        if (!pair) {
          pair = { host: null, guest: null };
          this.sessions.set(sidHex, pair);
        }
        if (att.r === "h") pair.host = ws;
        else pair.guest = ws;
      }
    }

    for (const [sidHex, pair] of this.sessions) {
      if (!pair.host || !pair.guest) {
        this.sessions.delete(sidHex);
      }
    }
  }

  private hostsPayload(): string {
    const hosts: Array<{ id: string; name: string }> = [];
    for (const [id, ws] of this.hostsById) {
      const att = this.readAttachment(ws);
      if (att && att.r === "h" && att.i === id && att.n !== null) {
        hosts.push({ id, name: att.n });
      }
    }
    hosts.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    return JSON.stringify({ t: "hosts", hosts });
  }

  private broadcastHosts(): void {
    const payload = this.hostsPayload();
    for (const ws of this.ctx.getWebSockets()) {
      const att = this.readAttachment(ws);
      if (att && att.r === "g") {
        this.safeSend(ws, payload);
      }
    }
  }

  private async syncAlarm(): Promise<void> {
    let earliest: number | null = null;
    for (const ws of this.ctx.getWebSockets()) {
      const att = this.readAttachment(ws);
      if (!att || att.r === "x") continue;
      if (earliest === null || att.e < earliest) earliest = att.e;
      if (att.r === "h" && att.i === null && att.d !== null && att.d < earliest) {
        earliest = att.d;
      }
    }

    if (this.cachedAlarmMs === undefined) {
      this.cachedAlarmMs = await this.ctx.storage.getAlarm();
    }

    if (earliest === null) {
      if (this.cachedAlarmMs !== null) {
        await this.ctx.storage.deleteAlarm();
        this.cachedAlarmMs = null;
      }
      return;
    }

    if (this.cachedAlarmMs !== earliest) {
      await this.ctx.storage.setAlarm(earliest);
      this.cachedAlarmMs = earliest;
    }
  }

  private readAttachment(ws: WebSocket): SocketAttachment | null {
    const raw: unknown = ws.deserializeAttachment();
    if (!raw || typeof raw !== "object") return null;
    const obj = raw as Partial<SocketAttachment>;
    if (obj.r !== "h" && obj.r !== "g" && obj.r !== "x") return null;
    return obj as SocketAttachment;
  }

  private safeSend(ws: WebSocket, data: string | ArrayBuffer): void {
    try {
      ws.send(data);
    } catch {
      // Peer closed concurrently; its webSocketClose/webSocketError handler cleans up.
    }
  }

  private safeClose(ws: WebSocket, code: number, reason: string): void {
    try {
      ws.close(code, reason);
    } catch {
      // Already closed.
    }
  }

  private completeCloseHandshake(ws: WebSocket, code: number, reason: string): void {
    try {
      if (code >= 1000 && code < 5000 && code !== 1004 && code !== 1005 && code !== 1006 && code !== 1015) {
        ws.close(code, reason);
      } else {
        ws.close();
      }
    } catch {
      // Already closed from our side.
    }
  }
}

function isValidHostName(name: string): boolean {
  if (name.length === 0 || CONTROL_CHAR_RE.test(name)) return false;
  const charCount = [...name].length;
  return charCount >= 1 && charCount <= MAX_HOST_NAME_CHARS;
}

function parseJsonObject(text: string): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(text);
    return typeof value === "object" && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

export function hasSession(packed: Uint8Array, sid: Uint8Array): boolean {
  for (let offset = 0; offset + SESSION_ID_BYTES <= packed.byteLength; offset += SESSION_ID_BYTES) {
    let match = true;
    for (let i = 0; i < SESSION_ID_BYTES; i++) {
      if (packed[offset + i] !== sid[i]) {
        match = false;
        break;
      }
    }
    if (match) return true;
  }
  return false;
}

export function addSession(packed: Uint8Array, sid: Uint8Array): Uint8Array {
  const next = new Uint8Array(packed.byteLength + SESSION_ID_BYTES);
  next.set(packed, 0);
  next.set(sid, packed.byteLength);
  return next;
}

export function removeSession(packed: Uint8Array, sid: Uint8Array): Uint8Array | null {
  for (let offset = 0; offset + SESSION_ID_BYTES <= packed.byteLength; offset += SESSION_ID_BYTES) {
    let match = true;
    for (let i = 0; i < SESSION_ID_BYTES; i++) {
      if (packed[offset + i] !== sid[i]) {
        match = false;
        break;
      }
    }
    if (match) {
      const next = new Uint8Array(packed.byteLength - SESSION_ID_BYTES);
      next.set(packed.subarray(0, offset), 0);
      next.set(packed.subarray(offset + SESSION_ID_BYTES), offset);
      return next;
    }
  }
  return null;
}

function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

function hexToBytes(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}
