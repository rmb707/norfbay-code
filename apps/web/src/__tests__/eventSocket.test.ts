// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterEach, beforeEach, expect, test } from "bun:test";
// @ts-ignore The app itself doesn't install Node's types.
import { Buffer } from "node:buffer";
// @ts-ignore As above.
import { constants, crc32, createDeflateRaw } from "node:zlib";

const page = globalThis as unknown as Record<string, unknown>;
const before = { window: page.window, document: page.document, WebSocket: page.WebSocket, DecompressionStream: page.DecompressionStream, reportError: page.reportError };
const location = { protocol: "http:", host: "mac.ts.net", href: "http://mac.ts.net/" };
// `key.ts` looks for the key of this browser as soon as it is loaded.
page.window = { location };
const { openEventSocket } = await import("../eventSocket");
page.window = before.window;

class Socket {
  static CONNECTING = 0;
  static OPEN = 1;
  static all: Socket[] = [];
  readyState = 0;
  onopen = () => {};
  onclose = () => {};
  onmessage = (_: { data: unknown }) => {};
  readonly url: string;
  constructor(url: URL) {
    this.url = String(url);
    Socket.all.push(this);
  }
  open() {
    this.readyState = 1;
    this.onopen();
  }
  close() {
    this.readyState = 3;
  }
}

let events: ReturnType<typeof openEventSocket>;
let heard: string[];
let downs: number;
let failOn: string | null;
let reported: unknown[];
let now: number;
let look: () => void;
const clock = Date.now;

beforeEach(() => {
  Socket.all = [];
  heard = [];
  downs = 0;
  failOn = null;
  reported = [];
  now = 1_000_000;
  Date.now = () => now;
  page.WebSocket = Socket;
  page.reportError = (error: unknown) => reported.push(error);
  page.document = Object.assign(new EventTarget(), { hidden: false });
  // Another try comes at once.
  const soon = (run: () => void) => setTimeout(run, 0);
  page.window = Object.assign(new EventTarget(), { setTimeout: soon, clearTimeout, setInterval: (run: () => void) => (look = run), clearInterval: () => {}, location });
});
afterEach(() => {
  events.close();
  Object.assign(page, before);
  Date.now = clock;
});

function open() {
  events = openEventSocket({
    onMessage: (data) => {
      if (data === failOn) throw new Error("this event fails");
      heard.push(data);
    },
    onUp: () => {},
    onDown: () => downs++,
  });
  Socket.all[0].open();
  return Socket.all[0];
}

const until = async (isSo: () => boolean) => {
  for (const end = clock() + 3000; !isSo() && clock() < end; ) await new Promise((resolve) => setTimeout(resolve, 1));
  expect(isSo()).toBe(true);
};

/** Packs events as the daemon does. */
function packer() {
  const stream = createDeflateRaw({ level: 1 });
  let sum = 0;
  return (event: string) =>
    new Promise<ArrayBuffer>((resolve) => {
      stream.write(`${event}\n`);
      stream.flush(constants.Z_SYNC_FLUSH, () => {
        const parts: Uint8Array[] = [];
        for (let part; (part = stream.read()); ) parts.push(part);
        const piece = new Uint8Array(Buffer.concat(parts));
        sum = crc32(`${event}\n`, sum);
        new DataView(piece.buffer).setUint32(piece.length - 4, sum);
        resolve(piece.buffer);
      });
    });
}

/** What the page still does when its clock says that this much time has passed, with a look every five seconds. */
const pass = (seconds: number) => {
  for (let at = 0; at < seconds; at += 5) {
    now += 5000;
    look();
  }
};
const PACKED = "ws://mac.ts.net/api/events/ws?pieces=true";
const PLAIN = "ws://mac.ts.net/api/events/ws";
const urls = () => Socket.all.map(({ url }) => url);
/** It has connected again, asks for text from now on, and still does after that connection is lost too. */
const staysPlain = async () => {
  const count = Socket.all.length;
  await until(() => Socket.all.length === count + 1);
  Socket.all[count].open();
  Socket.all[count].onmessage({ data: "as text" });
  expect(heard.at(-1)).toBe("as text");
  Socket.all[count].onclose();
  await until(() => Socket.all.length === count + 2);
  expect(urls().slice(count)).toEqual([PLAIN, PLAIN]);
};

test("each packed event arrives without waiting for the next one", async () => {
  const socket = open();
  expect(socket.url).toBe(PACKED);
  const pack = packer();
  const sent = ["one", '{"text":"zwölf 模型 🙂"}', "x".repeat(200_000) + "é".repeat(50_000), "", "last"];
  for (const [at, event] of sent.entries()) {
    socket.onmessage({ data: await pack(event) });
    await until(() => heard.length === at + 1);
  }
  expect(heard).toEqual(sent);
});

test("text from an older NB Code is read as before", () => {
  const socket = open();
  socket.onmessage({ data: "plain" });
  expect(heard).toEqual(["plain"]);
});

test("a browser that can't unpack doesn't ask for it", () => {
  delete page.DecompressionStream;
  expect(open().url).toBe(PLAIN);
});

test("after a damaged piece it connects again and asks for text", async () => {
  const socket = open();
  const pack = packer();
  socket.onmessage({ data: await pack("one") });
  await until(() => heard.length === 1);
  await pack("lost on the way");
  socket.onmessage({ data: new Uint8Array([0xff, 0xff, 0xff, 0xff]).buffer });
  socket.onmessage({ data: await pack("two") });
  await until(() => downs === 1);
  expect([heard, socket.readyState]).toEqual([["one"], 3]);
  await staysPlain();
});

for (const [name, spoil] of Object.entries({
  "a piece that got lost": (pieces: ArrayBuffer[]) => pieces.splice(2, 1),
  "a piece that came twice": (pieces: ArrayBuffer[]) => pieces.splice(2, 0, pieces[2].slice(0)),
  "pieces in another order": (pieces: ArrayBuffer[]) => pieces.splice(2, 2, pieces[3], pieces[2]),
  "one changed bit": (pieces: ArrayBuffer[]) => (new Uint8Array(pieces[2])[3] ^= 4),
  "a piece that is cut off": (pieces: ArrayBuffer[]) => pieces.splice(2, 1, pieces[2].slice(0, 3)),
  "an empty piece": (pieces: ArrayBuffer[]) => pieces.splice(2, 0, new ArrayBuffer(0)),
})) {
  test(`${name} never becomes an event, and the page goes on with text`, async () => {
    const socket = open();
    const pack = packer();
    const sent = Array.from({ length: 8 }, (_, n) => `{"text":"The build reads file ${n} of 8","n":${n * 7}}`);
    const pieces: ArrayBuffer[] = [];
    for (const event of sent) pieces.push(await pack(event));
    spoil(pieces);
    for (const data of pieces) socket.onmessage({ data });
    await until(() => downs === 1);
    expect(heard).toEqual(sent.slice(0, heard.length));
    expect(heard.length).toBeLessThan(4);
    await staysPlain();
  });
}

/** Stands in for a browser whose unpacking is broken. */
const broken = (transform: Transformer<Uint8Array, Uint8Array>) => class extends TransformStream<Uint8Array, Uint8Array> { constructor() { super(transform); } };

test("a browser that takes the pieces and gives nothing back gets text within ten seconds", async () => {
  page.DecompressionStream = broken({ transform: () => {} });
  const socket = open();
  const pack = packer();
  socket.onmessage({ data: await pack("one") });
  pass(10);
  expect([heard, downs]).toEqual([[], 1]);
  await staysPlain();
});

test("a browser that stops giving anything back gets text, also when more pieces come", async () => {
  let left = 1;
  const real = new (before.DecompressionStream as typeof DecompressionStream)("deflate-raw");
  const [writer, reader] = [real.writable.getWriter(), real.readable.getReader()];
  page.DecompressionStream = broken({
    transform: async (piece, out) => {
      if (left-- < 1) return;
      void writer.write(piece as BufferSource);
      out.enqueue((await reader.read()).value!);
    },
  });
  const socket = open();
  const pack = packer();
  socket.onmessage({ data: await pack("one") });
  await until(() => heard.length === 1);
  pass(20);
  expect(downs).toBe(0);
  socket.onmessage({ data: await pack("more") });
  pass(5);
  expect([heard, downs]).toEqual([["one"], 1]);
  // One that comes late, when the next connection is on its way, doesn't end that one too.
  await until(() => Socket.all.length === 2);
  socket.onmessage({ data: await pack("more") });
  pass(5);
  expect([heard, downs]).toEqual([["one"], 1]);
  Socket.all[1].open();
  Socket.all[1].onmessage({ data: "as text" });
  expect([heard, urls()]).toEqual([["one", "as text"], [PACKED, PLAIN]]);
});

for (const [name, stream] of Object.entries({
  "can't be made": class { constructor() { throw new TypeError("Unsupported compression format"); } },
  "gives back something else": broken({ transform: (_, out) => out.enqueue(new TextEncoder().encode('{"wrong":true}\n')) }),
  "ends early": broken({ transform: (_, out) => out.terminate() }),
  fails: broken({ transform: () => { throw new Error("broken"); } }),
})) {
  test(`a DecompressionStream that ${name} leads to text`, async () => {
    page.DecompressionStream = stream;
    const socket = open();
    if (socket.url === PACKED) {
      socket.onmessage({ data: await packer()("one") });
      await staysPlain();
    }
    expect(heard).not.toContain('{"wrong":true}');
    expect(urls().at(-1)).toBe(PLAIN);
  });
}

test("a connection on which nothing arrives after it opened gets text", async () => {
  open();
  pass(10);
  expect(downs).toBe(1);
  await staysPlain();
});

test("a proxy that lets the start through and then holds everything back gets one more chance", async () => {
  const [first, second] = [open(), 1];
  first.onmessage({ data: await packer()("one") });
  await until(() => heard.length === 1);
  pass(300);
  // It worked for long before, so this was the network.
  expect(downs).toBe(1);
  await until(() => Socket.all.length === 2);
  expect(Socket.all[second].url).toBe(PLAIN);
});

test("sleep and a lost network don't end packed events", async () => {
  const awake = open();
  const pack = packer();
  // It fell asleep right after it opened.
  now += 60 * 60_000;
  look();
  await until(() => Socket.all.length === 2);
  expect(urls()).toEqual([PACKED, PACKED]);
  expect(awake.readyState).toBe(3);
  const next = Socket.all[1];
  next.open();
  for (let at = 0; at < 10; at++) {
    next.onmessage({ data: at ? await pack(`ping ${at}`) : await pack("ping 0") });
    await until(() => heard.length === at + 1);
    pass(20);
  }
  // A dead line, long after it opened.
  pass(50);
  await until(() => Socket.all.length === 3);
  expect(Socket.all[2].url).toBe(PACKED);
});

test("asleep between a piece and its event, the page gives it time", async () => {
  page.DecompressionStream = broken({ transform: () => {} });
  const socket = open();
  socket.onmessage({ data: await packer()("one") });
  now += 40_000;
  look();
  expect(downs).toBe(0);
  pass(5);
  expect(downs).toBe(1);
});

test("when packed events are refused, it asks for text now and then", async () => {
  open().onclose();
  for (let n = 1; n < 12; n++) {
    await until(() => Socket.all.length === n + 1);
    Socket.all[n].onclose();
  }
  expect(urls().slice(1, 12).map((url) => url === PLAIN)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map((n) => n % 6 === 5));
});

test("a new connection starts a new stream and nothing comes from the old one", async () => {
  const old = open();
  const packOld = packer();
  old.onmessage({ data: await packOld("one") });
  await until(() => heard.length === 1);
  old.onmessage({ data: await packOld("too late") });
  old.onclose();
  await until(() => Socket.all.length === 2);
  expect(Socket.all[1].url).toBe(PACKED);
  Socket.all[1].open();
  Socket.all[1].onmessage({ data: await packer()("two") });
  await until(() => heard.length > 1);
  expect(heard).toEqual(["one", "two"]);
  expect(downs).toBe(1);
});

test("an event that fails doesn't end the stream", async () => {
  const socket = open();
  const pack = packer();
  failOn = "bad";
  for (const event of ["one", "bad", "two"]) socket.onmessage({ data: await pack(event) });
  await until(() => heard.length === 2);
  expect([heard, downs, reported.length]).toEqual([["one", "two"], 0, 1]);
});
