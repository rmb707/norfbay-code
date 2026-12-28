import { openSocket } from "./key";
import { accountChanged } from "./link/accountApi";

/** The daemon sends something at least every 20 seconds. */
const SILENCE_MS = 45_000;
const CONNECT_MS = 10_000;
const CHECK_MS = 5_000;
/** An event is there this long after its piece, and the first one this long after the connection. */
const UNPACK_MS = 4_000;
const NEW_LINE = 10;

interface EventSocketHandlers {
  onMessage: (data: string) => void;
  onUp: () => void;
  onDown: () => void;
}

/** The table of CRC-32, the check that zip files use too. */
const CRC = Uint32Array.from({ length: 256 }, (_, sum) => {
  for (let bit = 0; bit < 8; bit++) sum = sum & 1 ? 0xedb88320 ^ (sum >>> 1) : sum >>> 1;
  return sum;
});

/** Reads the events for a window on another device, one from each piece (`PackedEvents` in the daemon).
 *  Deflate itself hardly notices when a piece is lost or changed: it goes on, with wrong text. So each piece brings
 *  the check of all text up to its end, and an event that doesn't fit it is never handed on. */
function unpacker(onEvent: (data: string) => void, onDamaged: () => void) {
  const { readable, writable } = new DecompressionStream("deflate-raw");
  const pieces = writable.getWriter();
  const checks: number[] = [];
  const read = async () => {
    const unpacked = readable.getReader();
    const decoder = new TextDecoder();
    let begun = "";
    let sum = -1;
    for (;;) {
      const { done, value } = await unpacked.read();
      if (done) throw new Error("The events ended");
      let from = 0;
      for (let at = 0; at < value.length; at++) {
        sum = CRC[(sum ^ value[at]) & 255] ^ (sum >>> 8);
        if (value[at] !== NEW_LINE) continue;
        if (~sum >>> 0 !== checks.shift()) throw new Error("The events are damaged");
        onEvent(begun + decoder.decode(value.subarray(from, at)));
        begun = "";
        from = at + 1;
      }
      begun += decoder.decode(value.subarray(from), { stream: true });
    }
  };
  read().catch(onDamaged);
  return {
    add: (piece: ArrayBuffer) => {
      if (piece.byteLength < 4) return onDamaged();
      const end = new DataView(piece, piece.byteLength - 4);
      checks.push(end.getUint32(0));
      // The check stands where every flushed piece of deflate ends with the same four bytes.
      end.setUint32(0, 0xffff);
      pieces.write(new Uint8Array(piece)).catch(onDamaged);
    },
    /** Whether a piece came whose event didn't. */
    isBehind: () => checks.length > 0,
  };
}

/** One connection for every event from the daemon. It is opened again whenever it is lost.
 *  It asks for packed events until the first sign that they don't get here. From then on this page asks for text. */
export function openEventSocket({ onMessage, onUp, onDown }: EventSocketHandlers) {
  let ws: WebSocket | null = null;
  let canUnpack = true;
  let unpack: ReturnType<typeof unpacker> | null = null;
  let openedAt = 0;
  let heardAt = 0;
  /** Since when a packed event should be here, or 0. */
  let dueSince = 0;
  let checkedAt = Date.now();
  let attempt = 0;
  let retryTimer: number | undefined;

  const connect = () => {
    window.clearTimeout(retryTimer);
    const hear = (data: string) => {
      if (ws !== socket) return;
      heardAt = Date.now();
      dueSince = unpack?.isBehind() ? heardAt : 0;
      try {
        if (data.includes('"account_changed"')) {
          const parsed = JSON.parse(data) as { type?: unknown; event?: { type?: unknown } };
          if (parsed.type === "account_changed" || parsed.event?.type === "account_changed") accountChanged();
        }
        onMessage(data);
      } catch (error) {
        // One event that fails must not end the stream it came in.
        reportError(error);
      }
    };
    unpack = null;
    dueSince = 0;
    // Something on the way could refuse the question for them, so now and then it isn't asked. Rarely, because
    // the first connection after a long time without a network should be a packed one.
    if (canUnpack && attempt % 6 < 5) {
      try {
        unpack = unpacker(hear, () => {
          if (ws === socket) losePacked();
        });
      } catch {
        // An older browser.
        canUnpack = false;
      }
    }
    const socket = openSocket(`/api/events/ws${unpack ? "?pieces=true" : ""}`);
    socket.binaryType = "arraybuffer";
    ws = socket;
    heardAt = Date.now();
    socket.onopen = () => {
      attempt = 0;
      openedAt = heardAt = Date.now();
      // The daemon says something at once.
      if (unpack) dueSince = heardAt;
      onUp();
    };
    socket.onmessage = ({ data }) => {
      // A late piece says nothing about the connection that took its place.
      if (ws !== socket) return;
      if (typeof data === "string") return hear(data);
      dueSince ||= Date.now();
      unpack?.add(data);
    };
    socket.onclose = () => {
      if (ws === socket) lose();
    };
  };

  const drop = () => {
    const dropped = ws;
    ws = null;
    dropped?.close();
  };

  const lose = () => {
    drop();
    onDown();
    const base = Math.min(15_000, 500 * 2 ** attempt++);
    const jittered = Math.round(base * (0.75 + Math.random() * 0.5));
    retryTimer = window.setTimeout(connect, jittered);
  };

  const losePacked = () => {
    canUnpack = false;
    lose();
  };

  // After sleep or a network change a dead connection can look open for many minutes.
  const check = () => {
    const now = Date.now();
    // It slept, or it was too busy to read what is here. That says nothing about packed events.
    const wasAway = now - checkedAt > 2 * CHECK_MS;
    checkedAt = now;
    if (!ws) return;
    if (dueSince && wasAway) dueSince = now;
    if (dueSince && now - dueSince > UNPACK_MS) return losePacked();
    const limit = ws.readyState === WebSocket.CONNECTING ? CONNECT_MS : SILENCE_MS;
    if (now - heardAt <= limit) return;
    // Silence soon after it opened: something on the way may hold packed events back.
    if (unpack && !wasAway && ws.readyState === WebSocket.OPEN && now - openedAt < 2 * SILENCE_MS) losePacked();
    else lose();
  };

  const retry = () => {
    check();
    if (ws) return;
    attempt = 0;
    connect();
  };
  const onNetworkChange = () => {
    drop();
    retry();
  };
  const onVisible = () => {
    if (!document.hidden) retry();
  };

  connect();
  const checkTimer = window.setInterval(check, CHECK_MS);
  window.addEventListener("online", onNetworkChange);
  document.addEventListener("visibilitychange", onVisible);
  return {
    /** Try again now instead of waiting for the next attempt. */
    retry,
    /** Lost when there is no connection. */
    send: (text: string) => {
      if (ws?.readyState === WebSocket.OPEN) ws.send(text);
    },
    close: () => {
      window.clearTimeout(retryTimer);
      window.clearInterval(checkTimer);
      window.removeEventListener("online", onNetworkChange);
      document.removeEventListener("visibilitychange", onVisible);
      drop();
    },
  };
}
