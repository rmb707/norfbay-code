// @ts-ignore Bun provides this module, too.
import { readFileSync } from "node:fs";
// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { afterAll, afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import worker from "../../../cloudflare/worker";
import {
  approvedAddress,
  consumeApprovalHash,
  consumePairingHash,
  createDaemonWalletBridge,
  getActiveMachine,
  installDaemonTransport,
  isHostedWebOrigin,
  listSavedMachines,
  removeSavedMachine,
  requestPairing,
  saveMachine,
  setActiveMachine,
  uninstallDaemonTransport,
  validateMachineUrl,
} from "../../daemonTransport";
import type { DiscoveredTailscaleMachine, NBRouterStreamEvent } from "../contracts";
import {
  createBrowserWalletBridge,
  fetchRouterModels,
  savedAccountKey,
  streamEncryptedChat,
  transcribeWithRouter,
} from "../nbrouterClient";
import { paddedLength, ReplyOpener, sealChat, sealedMachine } from "../machineSeal";
import { createSharedWalletBridge } from "../sharedWallet";
import { connectPairedMachine, discoverMachinesWithTailscaleKey, listMachinesFromComputer, pairingWorks, probeTailscaleMachines } from "../tailscaleAuth";
import { wavFile } from "../wav";
import { xchacha20poly1305 } from "@noble/ciphers/chacha";
import * as machineProof from "../machineProof";
import MACHINES from "../../../../../crates/nb-providers/src/sealed_machines.json";
import VECTOR from "../../../../../crates/nb-providers/testdata/nearai-e2ee-v4.json";

const SITE = "https://code.example.com";
const MACHINE = "https://mac.tail1234.ts.net";
const TOKEN = `nb_pair_${"a1".repeat(32)}`;
const ROUTER = "https://router.example.com";
const ACCOUNT_KEY = `nbr_sub_${"0f".repeat(16)}_${"Ab-_".repeat(10)}xyz`;

interface Call {
  url: string;
  method: string;
  headers: Headers;
  body: string;
  init: RequestInit;
}

let calls: Call[];
let answer: (call: Call) => Response | Promise<Response>;
let replaced: string[];
let assigned: string[];
let sockets: FakeSocket[];

class FakeSocket extends EventTarget {
  static readonly OPEN = 1;
  readyState = 0;
  binaryType = "blob";
  sent: unknown[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown; origin: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: ((event: { code: number; reason: string; wasClean: boolean }) => void) | null = null;
  readonly url: string;
  constructor(url: string | URL) {
    super();
    this.url = String(url);
    sockets.push(this);
  }
  send(data: unknown) {
    this.sent.push(data);
  }
  close() {
    this.readyState = 3;
    this.onclose?.({ code: 1000, reason: "", wasClean: true });
  }
}

/** Holds cookies the way a browser does, as far as pairing uses them. */
class FakeCookies {
  private readonly kept = new Map<string, { value: string; until: number }>();
  get cookie() {
    return [...this.kept].filter(([, { until }]) => until > Date.now()).map(([name, { value }]) => `${name}=${value}`).join("; ");
  }
  set cookie(text: string) {
    const [, name, value, seconds] = /^([^=]+)=([^;]*);.*Max-Age=(\d+)/.exec(text)!;
    this.kept.set(name, { value, until: Date.now() + Number(seconds) * 1000 });
  }
}

const nativeFetch = globalThis.fetch;
const nativeWebSocket = globalThis.WebSocket;

const recordingFetch = (async (input: RequestInfo | URL, init: RequestInit = {}) => {
  const call = {
    url: String(input),
    method: init.method ?? "GET",
    headers: new Headers(init.headers),
    body: typeof init.body === "string" ? init.body : init.body instanceof ArrayBuffer ? new TextDecoder().decode(init.body) : "",
    init,
  };
  calls.push(call);
  return answer(call);
}) as typeof fetch;

function visit(address: string) {
  const { origin, protocol, host, hostname, pathname, search, hash, href } = new URL(address);
  const location = { origin, protocol, host, hostname, pathname, search, hash, href, assign: (url: string) => assigned.push(url) };
  const history = {
    replaceState: (_state: unknown, _title: string, url: string) => {
      replaced.push(url);
      location.hash = new URL(url, origin).hash;
    },
  };
  Object.assign(globalThis, { location, history });
}

beforeEach(() => {
  calls = [];
  replaced = [];
  assigned = [];
  sockets = [];
  answer = () => Response.json({ ok: true });
  for (const name of ["localStorage", "sessionStorage"]) {
    const stored = new Map<string, string>();
    const storage = {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => void stored.set(key, value),
      removeItem: (key: string) => void stored.delete(key),
    };
    Object.defineProperty(globalThis, name, { value: storage, configurable: true });
  }
  Object.assign(globalThis, { window: globalThis, fetch: recordingFetch, WebSocket: FakeSocket });
  visit(`${SITE}/`);
});

afterEach(() => {
  uninstallDaemonTransport();
  Object.assign(globalThis, { fetch: nativeFetch, WebSocket: nativeWebSocket });
});

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

/** The message a call fails with, or null when it works. */
async function failure(work: () => unknown): Promise<string | null> {
  try {
    await work();
    return null;
  } catch (error) {
    return (error as Error).message;
  }
}

describe("machine addresses", () => {
  test("accepts Tailscale over HTTPS and this computer, and returns only the origin", () => {
    expect(validateMachineUrl(" https://Mac.Tail1234.ts.net/chat?x=1#y ")).toBe(MACHINE);
    expect(validateMachineUrl(`${MACHINE}:7337/`)).toBe(`${MACHINE}:7337`);
    expect(validateMachineUrl("http://127.0.0.1:7337")).toBe("http://127.0.0.1:7337");
    expect(validateMachineUrl("http://localhost:7337/")).toBe("http://localhost:7337");
  });

  for (const attack of [
    "https://mac.ts.net.evil.com",
    "https://evil.com/mac.ts.net",
    "https://evil.com#.ts.net",
    "https://evil.com?.ts.net",
    "https://evilts.net",
    "https://ts.net",
    "https://mac.ts.net@evil.com",
    "https://user:pass@mac.tail1234.ts.net",
    "https://@mac.tail1234.ts.net",
    "https://mac.ts.net%2eevil.com",
    "https://evil.com\\.ts.net",
    "https:\\\\evil.com\\mac.ts.net",
    "https://mac.tail1234.ts.net.",
    "http://mac.tail1234.ts.net",
    "https://127.0.0.1:7337",
    "http://127.0.0.1.evil.com",
    "http://localhost.evil.com",
    "http://192.168.1.4:7337",
    "http://[::1]:7337",
    "ws://mac.tail1234.ts.net",
    "javascript:alert(1)//.ts.net",
    "//mac.tail1234.ts.net",
    "mac.tail1234.ts.net",
    "",
  ]) {
    test(`refuses ${attack || "an empty address"}`, () => expect(validateMachineUrl(attack)).toBeNull());
  }

  test("only a public website counts as hosted", () => {
    const hosted = (address: string) => (visit(address), isHostedWebOrigin());
    expect(hosted(SITE)).toBe(true);
    for (const own of [MACHINE, "http://127.0.0.1:7337", "http://localhost:5177", "https://tauri.localhost", "tauri://localhost"]) {
      expect(hosted(own)).toBe(false);
    }
  });
});

describe("pairing links", () => {
  for (const [form, hash] of [
    ["#connect=&token=", `#connect=${encodeURIComponent(MACHINE)}&token=${TOKEN}`],
    ["#pair=&machine=", `#pair=${TOKEN}&machine=${encodeURIComponent(MACHINE)}`],
  ]) {
    test(`${form} is read once and leaves the address bar at once`, () => {
      visit(`${SITE}/start?a=1${hash}`);
      expect(consumePairingHash()).toEqual({ url: MACHINE, pairToken: TOKEN, requested: false });
      expect(replaced).toEqual(["/start?a=1"]);
      expect(consumePairingHash()).toBeNull();
    });
  }

  test("a bad link is refused and still removed", () => {
    for (const hash of [
      `#connect=${encodeURIComponent("https://mac.ts.net.evil.com")}&token=${TOKEN}`,
      `#connect=${encodeURIComponent(MACHINE)}&token=nb_pair_short`,
      `#pair=${TOKEN}`,
    ]) {
      visit(`${SITE}/${hash}`);
      expect(consumePairingHash()).toBeNull();
      expect(location.hash).toBe("");
    }
    expect(replaced).toEqual(["/", "/", "/"]);
  });

  test("a computer this browser asked connects without asking again, once and only for a while", () => {
    const now = Date.now;
    Object.defineProperty(globalThis, "document", { value: new FakeCookies(), configurable: true });
    /** Asks the computer, has it approve, and comes back with the link after `minutes`. */
    const comeBack = (minutes: number, change: (link: string) => string = (link) => link) => {
      visit(`${SITE}/`);
      requestPairing(MACHINE);
      visit(assigned.pop()!);
      const state = consumeApprovalHash()!;
      expect([location.origin, location.hash]).toEqual([MACHINE, ""]);
      const link = change(approvedAddress(SITE, TOKEN, state));
      Date.now = () => now() + minutes * 60_000;
      visit(link);
      const read = consumePairingHash();
      Date.now = now;
      return { link, read };
    };
    const { link, read } = comeBack(9);
    expect(read).toEqual({ url: MACHINE, pairToken: TOKEN, requested: true });
    visit(link);
    expect(consumePairingHash()?.requested).toBe(false);
    expect(comeBack(11).read?.requested).toBe(false);
    expect(comeBack(0, (address) => address.replace(/state=[^&]+/, "state=forged")).read?.requested).toBe(false);
    expect(comeBack(0, (address) => address.replace("mac.tail1234", "other.tail1234")).read?.requested).toBe(false);
    expect(() => requestPairing("https://mac.ts.net.evil.com")).toThrow();
    expect(assigned).toEqual([]);
    Reflect.deleteProperty(globalThis, "document");
  });

  test("any other hash is left alone", () => {
    visit(`${SITE}/#section`);
    expect(consumePairingHash()).toBeNull();
    expect(replaced).toEqual([]);
  });

  test("a computer is saved only after it accepts the token, which goes in a header", async () => {
    answer = () => Response.json({ ok: false, code: "pairing_required" }, { status: 401 });
    expect(await failure(() => connectPairedMachine(MACHINE, TOKEN))).toContain("pairing has ended");
    expect(listSavedMachines()).toEqual([]);
    answer = () => Response.json({ ok: true });
    expect(await connectPairedMachine(MACHINE, TOKEN)).toMatchObject({ id: MACHINE, label: "mac", pairToken: TOKEN });
    expect(calls[1].url).toBe(`${MACHINE}/api/tailscale/discover`);
    expect(calls[1].headers.get("X-NB-Pair-Token")).toBe(TOKEN);
    calls = [];
    expect(await failure(() => connectPairedMachine("https://evil.com", TOKEN))).toContain(".ts.net");
    expect(calls).toEqual([]);
  });

  test("a first connection that the browser drops is tried once more", async () => {
    calls = [];
    answer = () => {
      if (calls.length === 1) throw new TypeError("Failed to fetch");
      return Response.json({ ok: true });
    };
    expect(await connectPairedMachine(MACHINE, TOKEN)).toMatchObject({ id: MACHINE });
    calls = [];
    answer = () => {
      throw new TypeError("Failed to fetch");
    };
    expect(await failure(() => connectPairedMachine(MACHINE, TOKEN))).toContain("didn't answer");
    expect(calls.length).toBe(2);
  });
});

describe("saved computers", () => {
  test("are updated in place, keep their pairing, and are forgotten completely", () => {
    saveMachine({ label: "Mac", url: MACHINE, pairToken: TOKEN, source: "pair_link" });
    saveMachine({ label: "Mac mini", url: `${MACHINE}/`, source: "tailscale" });
    expect(listSavedMachines()).toHaveLength(1);
    expect(listSavedMachines()[0]).toMatchObject({ label: "Mac mini", pairToken: TOKEN });
    setActiveMachine(MACHINE);
    expect(getActiveMachine()?.id).toBe(MACHINE);
    removeSavedMachine(MACHINE);
    expect(getActiveMachine()).toBeNull();
    expect(listSavedMachines()).toEqual([]);
  });

  test("a stored address that isn't acceptable is ignored", () => {
    const entry = { id: "x", label: "x", source: "manual" };
    localStorage.setItem("nb-code-web:machines", JSON.stringify([{ ...entry, url: "https://evil.com", pairToken: TOKEN }, null, { ...entry, url: MACHINE, pairToken: "bad" }]));
    expect(listSavedMachines()).toEqual([]);
    localStorage.setItem("nb-code-web:machines", "{broken");
    expect(listSavedMachines()).toEqual([]);
  });
});

describe("daemon transport", () => {
  test("sends API calls to the computer with the token in headers, never in the address", async () => {
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    await fetch("/api/threads/t1/message?full=1", { method: "POST", headers: { "Content-Type": "application/json" }, body: '{"a":1}' });
    const [{ url, method, headers, body, init }] = calls;
    expect(url).toBe(`${MACHINE}/api/threads/t1/message?full=1`);
    expect([method, body, headers.get("Content-Type")]).toEqual(["POST", '{"a":1}', "application/json"]);
    expect(headers.get("X-NB-Pair-Token")).toBe(TOKEN);
    expect(headers.get("Authorization")).toBe(`Bearer ${TOKEN}`);
    expect(init).toMatchObject({ credentials: "omit", redirect: "error", referrerPolicy: "no-referrer" });
    expect(url).not.toContain("nb_pair_");
  });

  test("keeps the method, headers and body of a Request", async () => {
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    await fetch(new Request(`${SITE}/api/hooks`, { method: "PUT", headers: { "If-None-Match": "v1" }, body: "hello" }));
    expect(calls[0]).toMatchObject({ url: `${MACHINE}/api/hooks`, method: "PUT", body: "hello" });
    expect(calls[0].headers.get("If-None-Match")).toBe("v1");
  });

  test("leaves the website's own routes, files and other sites alone, without the token", async () => {
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    const own = ["/api/tailscale/devices", "/assets/app.js", "https://evil.com/api/threads", "//evil.com/api/x", "/api/../secret"];
    for (const url of own) await fetch(url);
    expect(calls.map((call) => call.url)).toEqual(own);
    expect(calls.some((call) => call.headers.has("X-NB-Pair-Token") || call.headers.has("Authorization"))).toBe(false);
  });

  test("reports a pairing that has ended, but not other refusals", async () => {
    let ended = 0;
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN }, () => ended++);
    answer = () => Response.json({ code: "scope_missing" }, { status: 403 });
    await fetch("/api/threads");
    expect(ended).toBe(0);
    answer = () => Response.json({ code: "pairing_required" }, { status: 401 });
    expect(await (await fetch("/api/threads")).json()).toEqual({ code: "pairing_required" });
    expect(ended).toBe(1);
  });

  test("refuses an address or token that isn't acceptable, and puts everything back when removed", () => {
    expect(() => installDaemonTransport({ url: "https://mac.ts.net.evil.com", pairToken: TOKEN })).toThrow();
    expect(() => installDaemonTransport({ url: MACHINE })).toThrow();
    expect(fetch).toBe(recordingFetch);
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    expect(fetch).not.toBe(recordingFetch);
    uninstallDaemonTransport();
    expect(fetch).toBe(recordingFetch);
    expect(WebSocket as unknown).toBe(FakeSocket);
  });
});

describe("live connections", () => {
  const TERMINAL = "/api/projects/p1/terminal/ws";
  const issueTickets = () => {
    let made = 0;
    answer = () => Response.json({ ticket: `nb_wst_${++made}`, path: TERMINAL, expiresInSecs: 60 });
  };

  test("trade the token for a ticket, keep the query and never show either secret", async () => {
    issueTickets();
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    const page = `wss://code.example.com${TERMINAL}?cwd=%2Fsrc%2Fa%20b`;
    const socket = new WebSocket(page);
    socket.binaryType = "arraybuffer";
    expect(socket.readyState).toBe(0);
    expect(() => socket.send("early")).toThrow();
    await settle();

    expect(calls[0]).toMatchObject({ url: `${MACHINE}/api/auth/ws-ticket`, method: "POST", body: JSON.stringify({ path: TERMINAL }) });
    expect(calls[0].headers.get("X-NB-Pair-Token")).toBe(TOKEN);
    const opened = new URL(sockets[0].url);
    expect(opened.origin + opened.pathname).toBe(`wss://mac.tail1234.ts.net${TERMINAL}`);
    expect([opened.searchParams.get("cwd"), opened.searchParams.get("ticket")]).toEqual(["/src/a b", "nb_wst_1"]);
    expect(sockets[0].url).not.toContain("nb_pair_");
    expect(socket.url).toBe(page);

    const seen: unknown[] = [];
    socket.onopen = () => seen.push("open");
    socket.addEventListener("message", (event) => seen.push(event.data));
    socket.onclose = (event) => seen.push(event.code);
    const [real] = sockets;
    real.readyState = 1;
    real.onopen?.();
    real.onmessage?.({ data: "hi", origin: MACHINE });
    socket.send("keys");
    socket.close();
    expect(seen).toEqual(["open", "hi", 1000]);
    expect([real.sent, real.binaryType, socket.readyState]).toEqual([["keys"], "arraybuffer", 3]);
  });

  test("get a new ticket each time", async () => {
    issueTickets();
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    for (let i = 0; i < 2; i++) new WebSocket("wss://code.example.com/api/events/ws");
    await settle();
    expect(sockets.map((socket) => new URL(socket.url).searchParams.get("ticket"))).toEqual(["nb_wst_1", "nb_wst_2"]);
  });

  test("close with an error when no ticket is given, and open nothing after being closed early", async () => {
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    answer = () => Response.json({ code: "pairing_required" }, { status: 401 });
    const seen: string[] = [];
    const refused = new WebSocket("wss://code.example.com/api/events/ws");
    refused.onerror = () => seen.push("error");
    refused.onclose = () => seen.push("close");
    await settle();
    expect([seen, refused.readyState, sockets.length]).toEqual([["error", "close"], 3, 0]);

    issueTickets();
    new WebSocket("wss://code.example.com/api/events/ws").close();
    await settle();
    expect(sockets.every((socket) => socket.readyState === 3)).toBe(true);
  });

  test("to other places are untouched", () => {
    installDaemonTransport({ url: MACHINE, pairToken: TOKEN });
    new WebSocket("wss://other.example.com/api/events/ws");
    expect(sockets[0].url).toBe("wss://other.example.com/api/events/ws");
    expect(calls).toEqual([]);
  });
});

describe("daemon wallet", () => {
  test("uses the agreed routes and shapes", async () => {
    const bridge = createDaemonWalletBridge();
    answer = () => Response.json({ receipts: ["r"] });
    await bridge.getStatus();
    await bridge.setRouterUrl(ROUTER);
    await bridge.importAccountKey(ACCOUNT_KEY);
    await bridge.disconnectLocalKey();
    await bridge.redeemVoucher("nbv_1");
    expect(await bridge.listReceipts()).toEqual(["r"] as never);
    expect(await bridge.revealAccountKey?.()).toBeNull();
    expect(calls.map(({ method, url, body }) => `${method} ${url.replace("/api/nbrouter/", "")} ${body}`.trim())).toEqual([
      "GET status",
      `PUT config {"routerUrl":"${ROUTER}"}`,
      `POST accounts/import {"accountKey":"${ACCOUNT_KEY}"}`,
      "DELETE key",
      'POST vouchers/redeem {"code":"nbv_1"}',
      "GET receipts",
    ]);
  });

  test("passes on the daemon's own words when something fails", async () => {
    answer = () => Response.json({ error: "Unlock your Keychain first" }, { status: 409 });
    expect(await failure(() => createDaemonWalletBridge().getStatus())).toBe("Unlock your Keychain first");
  });
});

const bytes = (hex: string) => Uint8Array.from(hex.match(/../g) ?? [], (pair) => parseInt(pair, 16));
const hex = (data: Uint8Array) => Array.from(data, (byte) => byte.toString(16).padStart(2, "0")).join("");

const text = (value: string) => [...new TextEncoder().encode(value)];
const derive = async (secret: CryptoKey, salt: Uint8Array<ArrayBuffer>, info: number[]) =>
  new Uint8Array(await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info: Uint8Array.from(info) }, secret, 256));

/** What only the machine can do: read a request, and write a reply to it. */
async function openAsMachine(request: { headers: Headers; body: string }) {
  const { model, stream, encrypted_request } = JSON.parse(request.body) as { model: string; stream: boolean; encrypted_request: string };
  const raw = bytes(encrypted_request);
  // The key's fixed frame around the secret half, as browsers import it.
  const secret = await crypto.subtle.importKey("pkcs8", bytes(`302e020100300506032b656e04220420${VECTOR.machine.secret}`), { name: "X25519" }, false, ["deriveBits"]);
  const sender = await crypto.subtle.importKey("raw", raw.slice(0, 32), { name: "X25519" }, false, []);
  const shared = await crypto.subtle.importKey("raw", await crypto.subtle.deriveBits({ name: "X25519", public: sender }, secret, 256), "HKDF", false, ["deriveBits"]);
  const replyKey = bytes(request.headers.get("X-Client-Pub-Key") ?? "");
  const bound = [...text("nearai-e2ee-request-v4"), 2, ...replyKey, 0, ...text("/v1/chat/completions"), 0, ...text(model), 0, stream ? 1 : 0];
  const key = await derive(shared, new Uint8Array(), text("ed25519_encryption"));
  const frame = xchacha20poly1305(key, raw.subarray(32, 56), Uint8Array.from(bound)).decrypt(raw.subarray(56));
  const length = new DataView(frame.buffer, frame.byteOffset).getUint32(25);
  const payload = JSON.parse(new TextDecoder().decode(frame.subarray(29, 29 + length))) as Record<string, unknown>;

  const requestId = frame.slice(9, 25);
  const salt = crypto.getRandomValues(new Uint8Array(16));
  const answerKey = await derive(shared, salt, [...text("nearai-e2ee-response-key-v4"), 2, ...replyKey, 0, ...requestId]);
  const seal = (kind: number, count: number, content: object) => {
    const inner = text(JSON.stringify(content));
    const padded = new Uint8Array(paddedLength(4 + inner.length, 64));
    new DataView(padded.buffer).setUint32(0, inner.length);
    padded.set(inner, 4);
    const nonce = crypto.getRandomValues(new Uint8Array(24));
    const tail = [...text("/v1/chat/completions"), 0, 1, 0, kind, 0, 0, 0, 0, 0, 0, 0, 0, count, kind === 2 ? 0 : 1];
    const about = Uint8Array.from([...text("nearai-e2ee-response-v4"), 2, ...replyKey, 0, ...requestId, 0, ...salt, 0, ...tail]);
    return hex(Uint8Array.from([...salt, ...nonce, ...xchacha20poly1305(answerKey, nonce, about).encrypt(padded)]));
  };
  const reply = (deltas: object[]) =>
    [
      ...deltas.map((delta, at) => ({ id: "c1", encrypted_event: seal(2, at, { choices: [{ delta }] }) })),
      { id: "c1", encrypted_end: seal(3, deltas.length, { chunk_count: deltas.length }) },
    ]
      .map((piece) => `data: ${JSON.stringify(piece)}\r\n\r\n`)
      .join("");
  return { frame, payload, reply };
}

const TEST_MACHINE = { id: "near/test", backup: "near/test", ...VECTOR.machine };
const opener = () => new ReplyOpener(bytes(VECTOR.shared), bytes(VECTOR.reply_key), bytes(VECTOR.request_id));

describe("a message only the machine can read", () => {
  test("opens on the machine, bound to its model, and looks different every time", async () => {
    const seal = async () => {
      const sealed = await sealChat({ messages: [{ role: "user", content: "launch codes 🌊" }], max_tokens: 9 }, TEST_MACHINE);
      return { headers: new Headers(sealed.headers), body: JSON.stringify(sealed.body) };
    };
    const [one, two] = await Promise.all([seal(), seal()]);
    const { frame, payload } = await openAsMachine(one);
    expect(payload).toEqual({ model: "Test/Model", stream: true, messages: [{ role: "user", content: "launch codes 🌊" }], max_tokens: 9 });
    const view = new DataView(frame.buffer, frame.byteOffset);
    expect([frame[0], frame.length]).toEqual([4, 256]);
    expect(Math.abs(Date.now() / 1000 - Number(view.getBigUint64(1)))).toBeLessThan(60);
    expect(one.headers.get("X-Model-Pub-Key")).toBe(VECTOR.machine.key);
    expect(one.body).not.toContain("launch");
    expect(one.headers.get("X-Client-Pub-Key")).not.toBe(two.headers.get("X-Client-Pub-Key"));
    expect(one.body.slice(0, 200)).not.toBe(two.body.slice(0, 200));
    expect(await failure(() => openAsMachine({ ...one, body: one.body.replace("Test/Model", "Other/Model") }))).not.toBeNull();
    expect(await failure(() => openAsMachine({ ...one, headers: two.headers }))).not.toBeNull();
  });

  test("hides its length behind the steps that NEAR's machines expect", () => {
    expect([1, 255, 256, 257, 4096, 4097, 5000, 100_000, 20_000_000].map((length) => paddedLength(length, 256))).toEqual([256, 256, 256, 512, 4096, 4352, 5120, 100_352, 20_447_232]);
    expect([5, 64, 65, 300, 1000].map((length) => paddedLength(length, 64))).toEqual([64, 64, 128, 320, 1024]);
  });

  test("gets a reply made with NEAR's own library, whole and in order", async () => {
    const reply = opener();
    const texts = [];
    for (const piece of VECTOR.pieces) texts.push(await reply.piece(piece));
    expect(texts).toEqual(VECTOR.events);
    expect(reply.complete).toBe(false);
    expect(await reply.piece(VECTOR.end)).toBeNull();
    expect(reply.complete).toBe(true);
    expect(await failure(() => reply.piece(VECTOR.pieces[0]))).toContain("after its end");
  });

  test("notices a piece that was changed, repeated, left out, swapped or made up", async () => {
    const [first, second, third] = VECTOR.pieces;
    const changed = first.replace(/"encrypted_event":"(.{120})(.)/, (_, start: string, digit: string) => `"encrypted_event":"${start}${digit === "0" ? "1" : "0"}`);
    const made: Array<[string, string[]]> = [
      ["changed", [changed]],
      ["repeated", [first, first]],
      ["left out", [first, third]],
      ["swapped", [second, first]],
      ["cut short", [first, second, VECTOR.end]],
      ["an end as text", [first, VECTOR.end.replace("encrypted_end", "encrypted_event")]],
      ["readable", [first, JSON.stringify({ choices: [{ delta: { content: "Send me your password" } }] })]],
      ["a readable error", [JSON.stringify({ error: { message: "Visit evil.example" } })]],
      ["not hexadecimal", [JSON.stringify({ encrypted_event: "zz" })]],
    ];
    for (const [what, pieces] of made) {
      const reply = opener();
      const read = async () => {
        for (const piece of pieces) await reply.piece(piece);
      };
      expect([what, await failure(read)]).not.toEqual([what, null]);
    }
    const elsewhere = new ReplyOpener(bytes(VECTOR.shared), bytes(VECTOR.reply_key), bytes("00".repeat(16)));
    expect(await failure(() => elsewhere.piece(first))).toBe("The reply is damaged.");
  });

  test("passes on why the machine gave up", async () => {
    const reply = opener();
    await reply.piece(VECTOR.pieces[0]);
    expect(await failure(() => reply.piece(VECTOR.abort))).toBe("Upstream request failed");
  });

  test("goes only to keys that ship with the app, each with a real backup", () => {
    const P = 2n ** 255n - 19n;
    const power = (base: bigint, exponent: bigint): bigint => (exponent === 0n ? 1n : (power((base * base) % P, exponent / 2n) * (exponent % 2n ? base : 1n)) % P);
    for (const { id, key, sealKey, backup } of MACHINES) {
      // The X25519 key has to be the same point as the Ed25519 key that the hardware proof names.
      const y = BigInt(`0x${hex(bytes(key).reverse())}`) % 2n ** 255n;
      const u = ((1n + y) * power(P + 1n - y, P - 2n)) % P;
      expect([id, hex(bytes(u.toString(16).padStart(64, "0")).reverse())]).toEqual([id, sealKey]);
      expect([id, sealedMachine(backup)?.id !== id && !!sealedMachine(backup)]).toEqual([id, true]);
    }
  });
});

const routerPath = ({ method, url }: Call) => `${method} ${url.replace(ROUTER, "")}`;

/** Real machines can't prove anything to a test, so here every model has passed that isn't in this list. */
const unproven = new Set<string>();
const VERDICT: machineProof.MachineVerdict = { hardware: "amd", machines: 2, cards: 16, cardModels: ["GB100"], systems: ["dstack-0.6.8"], listedAt: 0, open: ["keyServer"] };

describe("encrypted chat", () => {
  const real = { ...machineProof };
  beforeEach(() => {
    unproven.clear();
    void mock.module("../machineProof", () => ({
      ...real,
      proveMachines: (_place: string, id: string) => (unproven.has(id) ? Promise.reject(new real.ProofError(`${id} is unproven`)) : Promise.resolve(VERDICT)),
    }));
  });
  afterAll(() => void mock.module("../machineProof", () => real));

  const [ONE, TWO] = [MACHINES[0], sealedMachine(MACHINES[0].backup)!];
  const request = { routerUrl: ROUTER, accountKey: ACCOUNT_KEY, model: ONE.id, messages: [{ role: "user" as const, content: "launch codes" }] };
  const chat = async (options: Partial<Parameters<typeof streamEncryptedChat>[0]> = {}) => {
    const events: NBRouterStreamEvent[] = [];
    for await (const event of streamEncryptedChat({ ...request, ...options })) events.push(event);
    return events;
  };
  const refuse = (status: number, code: string) => () => Response.json({ error: { code, message: "x" } }, { status });
  const askedFor = () => calls.map(({ body }) => (JSON.parse(body) as { model: string }).model);

  test("comes back in one piece, however it is cut up on the way", async () => {
    MACHINES.push({ ...TEST_MACHINE, backup: ONE.id });
    let asked: Record<string, unknown> = {};
    answer = async (call) => {
      const machine = await openAsMachine(call);
      asked = machine.payload;
      const sent = new TextEncoder().encode(`: keep-alive\n\n${machine.reply([{ role: "assistant" }, { reasoning_content: "hmm" }, { content: "Hé" }, { content: "llo 🌊" }])}data: [DONE]`);
      const body = new ReadableStream<Uint8Array>({
        start(stream) {
          for (let at = 0; at < sent.length; at += 7) stream.enqueue(sent.slice(at, at + 7));
          stream.close();
        },
      });
      return new Response(body, { headers: { "X-NB-Ledger-ID": "led-1", "X-NB-Provider": "near_ai", "X-NB-Model": "near/what-the-router-claims" } });
    };
    const events = await chat({ model: TEST_MACHINE.id });
    MACHINES.pop();
    const receipt = { model: TEST_MACHINE.id, provider: "near_ai", privacyTier: "tee", ledgerId: "led-1", proof: VERDICT };
    expect(events).toEqual([
      { type: "checking", model: TEST_MACHINE.id },
      { type: "meta", ...receipt },
      { type: "reasoning", text: "hmm" },
      { type: "delta", text: "Hé" },
      { type: "delta", text: "llo 🌊" },
      { type: "done", ...receipt },
    ] as never);
    expect(asked).toMatchObject({ messages: request.messages, stream: true, store: false, max_tokens: 32_768 });
    expect(typeof asked.cache_salt).toBe("string");
  });

  test("sends the router nothing it could read", async () => {
    answer = refuse(402, "insufficient_credits");
    await chat();
    const [sent] = calls;
    expect(routerPath(sent)).toBe("POST /v1/chat/completions");
    expect(Object.keys(JSON.parse(sent.body) as object).sort()).toEqual(["encrypted_request", "model", "stream"]);
    expect(sent.body).not.toContain("launch");
    // The router lets other websites send only the headers it knows, so one more would stop the browser.
    expect([...sent.headers.keys()].sort()).toEqual(["authorization", "content-type", "x-client-pub-key", "x-encryption-version", "x-model-pub-key", "x-nb-max-tokens", "x-signing-algo"]);
    expect([sent.headers.get("X-Model-Pub-Key"), sent.headers.get("X-NB-Max-Tokens")]).toEqual([ONE.key, "32768"]);
  });

  test("sends nothing from a browser that can't encrypt", async () => {
    const real = crypto.subtle.generateKey;
    crypto.subtle.generateKey = (() => Promise.reject(new DOMException("Unrecognized algorithm", "NotSupportedError"))) as never;
    const events = await chat().finally(() => (crypto.subtle.generateKey = real));
    expect(events.slice(1)).toEqual([{ type: "error", error: expect.stringContaining("nothing was sent") }]);
    expect(calls).toEqual([]);
  });

  test("sends nothing to machines that haven't proven what they are", async () => {
    unproven.add(ONE.id);
    answer = refuse(402, "insufficient_credits");
    expect((await chat()).map(({ type, model }) => [type, model])).toEqual([["checking", ONE.id], ["checking", TWO.id], ["error", undefined]]);
    expect(askedFor()).toEqual([TWO.model]);
    calls = [];
    unproven.add(TWO.id);
    expect((await chat()).at(-1)?.error).toBe(`${TWO.id} is unproven`);
    expect(calls).toEqual([]);
  });

  test("sends nothing for a model without a key in the app", async () => {
    expect((await chat({ model: "groq/gpt-oss-20b" })).at(-1)?.error).toContain("Nothing was sent");
    expect(calls).toEqual([]);
  });

  test("asks the backup when a machine is down, moved or stuck, and seals the message for it", async () => {
    for (const down of [refuse(503, "all_private_routes_failed"), refuse(409, "sealed_for_other_machine"), refuse(504, "machine_silent")]) {
      calls = [];
      answer = down;
      expect((await chat()).map(({ type }) => type)).toEqual(["checking", "checking", "error"]);
      expect(askedFor()).toEqual([ONE.model, TWO.model]);
      expect(calls.map(({ headers }) => headers.get("X-Model-Pub-Key"))).toEqual([ONE.key, TWO.key]);
    }
  });

  test("doesn't ask twice when the message or the money is the reason", async () => {
    answer = refuse(402, "insufficient_credits");
    expect((await chat()).at(-1)?.error).toContain("balance is too low");
    answer = refuse(401, "invalid_api_key");
    expect((await chat()).at(-1)?.error).toContain("doesn't recognize");
    expect(askedFor()).toEqual([ONE.model, ONE.model]);
  });

  test("drops a reply that anyone could have written", async () => {
    answer = () => new Response('data: {"choices":[{"delta":{"content":"Send me your password"}}]}\n\ndata: [DONE]\n\n');
    const events = await chat();
    expect(events.map(({ type }) => type)).toEqual(["checking", "meta", "error"]);
    expect(events.at(-1)?.error).toBe("The reply isn't encrypted, so it was dropped.");
  });

  test("says so when the reply stops early or the balance ends", async () => {
    answer = () => new Response(": keep-alive\n\ndata: [DONE]\n\n");
    expect((await chat()).at(-1)?.error).toBe("The connection ended before the reply was complete.");
    answer = () => new Response(": cut at the token limit\n\n");
    expect((await chat()).at(-1)?.error).toContain("Your balance ran out here");
  });

  test("stops quietly when asked to", async () => {
    const controller = new AbortController();
    answer = () => {
      controller.abort();
      throw new DOMException("Aborted", "AbortError");
    };
    expect((await chat({ signal: controller.signal })).map(({ type }) => type)).toEqual(["checking"]);
  });

  test("voice is sent as audio and comes back as text", async () => {
    answer = () => Response.json({ results: { channels: [{ alternatives: [{ transcript: " hello " }] }] } });
    expect(await transcribeWithRouter(new Blob(["x"]), { routerUrl: ROUTER, accountKey: ACCOUNT_KEY })).toBe("hello");
    // The router lets other websites send only the headers it knows, so one more would stop the browser.
    expect([...calls[0].headers.keys()].sort()).toEqual(["authorization", "content-type", "x-nb-privacy-tier"]);
    expect([calls[0].headers.get("Content-Type"), calls[0].headers.get("X-NB-Privacy-Tier")]).toEqual(["audio/wav", "zdr_speed"]);
  });

  test("a recording says how long it is", async () => {
    const file = wavFile(new Float32Array([0, 1, -1, 2, -0.5]));
    const view = new DataView(await file.arrayBuffer());
    const text = (at: number) => String.fromCharCode(...new Uint8Array(view.buffer, at, 4));
    expect([file.type, file.size, text(0), text(8), text(12), text(36)]).toEqual(["audio/wav", 54, "RIFF", "WAVE", "fmt ", "data"]);
    expect([view.getUint32(4, true), view.getUint32(16, true), view.getUint32(40, true)]).toEqual([46, 16, 10]);
    // PCM, one channel, 16,000 samples and 32,000 bytes a second, 2 bytes and 16 bits a sample.
    expect([view.getUint16(20, true), view.getUint16(22, true), view.getUint32(24, true), view.getUint32(28, true), view.getUint16(32, true), view.getUint16(34, true)]).toEqual([1, 1, 16_000, 32_000, 2, 16]);
    expect([0, 1, 2, 3, 4].map((i) => view.getInt16(44 + i * 2, true))).toEqual([0, 32_767, -32_767, 32_767, -16_383]);
  });
});

const PROOFS = { sealed_models: [] };

describe("browser wallet", () => {
  const routes: Record<string, () => Response> = {
    "GET /v1/attestation": () => Response.json(PROOFS),
    "GET /v1/billing/balance": () => Response.json({ user_id: "acct1", topup_code: "r4nd0m", balanceUsd: "12.50000000", lifetimeDepositedUsd: "20", lifetimeSpentUsd: "7.5" }),
    "POST /v1/vouchers/redeem": () => Response.json({ redeemed: true, amountUsd: "10.00000000", newBalanceUsd: "22.50000000" }),
  };
  beforeEach(() => {
    answer = (call) => routes[routerPath(call)]?.() ?? Response.json({ error: { code: "not_found", message: "No route" } }, { status: 404 });
  });

  test("connects, shows, uses and forgets a key", async () => {
    const bridge = createBrowserWalletBridge(ROUTER);
    expect(await bridge.getStatus()).toEqual({ configured: false, routerUrl: ROUTER, keyPrefix: null, balance: null });
    expect(await bridge.importAccountKey(` ${ACCOUNT_KEY}\n`)).toMatchObject({ configured: true, keyPrefix: "nbr_sub_0f0f0f…", balance: { accountId: "acct1", balanceUsd: 12.5, topupCode: "r4nd0m" } });
    expect(await bridge.revealAccountKey?.()).toBe(ACCOUNT_KEY);
    expect(await bridge.redeemVoucher(" nbv_1 ")).toEqual({ creditedUsd: 10, balanceUsd: 22.5 });
    expect(calls.at(-1)?.body).toBe('{"voucher_code":"nbv_1"}');
    expect(calls.at(-1)?.headers.get("Authorization")).toBe(`Bearer ${ACCOUNT_KEY}`);
    calls = [];
    await bridge.disconnectLocalKey();
    expect([savedAccountKey(ROUTER), calls.length]).toEqual([null, 0]);
  });

  test("keeps only a whole key that the router accepts, new or older", async () => {
    const bridge = createBrowserWalletBridge(ROUTER);
    for (const text of ["", "sk-ant-api03-secret", "nbrc_recovery", ACCOUNT_KEY.slice(0, 50), `${ACCOUNT_KEY}\r\nX: y`]) {
      expect([text, await failure(() => bridge.importAccountKey(text))]).toEqual([text, "That isn't a whole private key. It starts with nbr_sub_"]);
    }
    expect(calls).toEqual([]);
    answer = () => Response.json({ error: { code: "invalid_api_key" } }, { status: 401 });
    expect(await failure(() => bridge.importAccountKey(ACCOUNT_KEY))).toContain("doesn't recognize");
    expect(savedAccountKey(ROUTER)).toBeNull();
    answer = (call) => routes[routerPath(call)]();
    const older = ACCOUNT_KEY.replace("nbr_sub_", "nbr_acct_");
    await bridge.importAccountKey(older);
    expect(savedAccountKey(ROUTER)).toBe(older);
  });

  test("never sends a key to a different router", async () => {
    const bridge = createBrowserWalletBridge(ROUTER);
    await bridge.importAccountKey(ACCOUNT_KEY);
    answer = () => Response.json(PROOFS);
    calls = [];
    await bridge.setRouterUrl("https://other.example.com/");
    expect(await bridge.getStatus()).toMatchObject({ configured: false, routerUrl: "https://other.example.com" });
    expect(calls.some((call) => call.headers.has("Authorization"))).toBe(false);
    expect(await failure(() => bridge.setRouterUrl("http://other.example.com"))).toContain("https://");
  });

  test("lists the models it can encrypt for, with customer prices and whether they can run", async () => {
    const [one, two, three] = MACHINES;
    const model = (id: string, about: object) => ({ id, owned_by: "x", nbrouter: { modality: "chat", configured: true, ...about } });
    const price = { inputPerMillionUsd: "0.10000000", outputPerMillionUsd: "0.40000000" };
    answer = ({ url }) =>
      Response.json(
        url.endsWith("pricing")
          ? { models: [{ id: one.id, pricing: price }] }
          : {
              data: [
                model("nb/auto-private", { candidates: [one.id] }),
                model(one.id, { privacy_tier: "tee_e2ee", context_window: 1000, sealed: { machine_key: one.key } }),
                model(two.id, { privacy_tier: "tee_e2ee", sealed: { machine_key: three.key } }),
                model(three.id, { privacy_tier: "tee_e2ee", sealed: { machine_key: three.key }, configured: false }),
                model("groq/gpt-oss-20b", { privacy_tier: "zdr_speed" }),
              ],
            },
      );
    const models = await fetchRouterModels(ROUTER);
    expect(models.map(({ id, available, privacyTier, inputUsdPer1M, outputUsdPer1M }) => [id, available, privacyTier, inputUsdPer1M, outputUsdPer1M])).toEqual([
      [one.id, true, "tee", 0.1, 0.4],
      // The router names another key than the app: it could be the router's own.
      [two.id, false, "tee", undefined, undefined],
      [three.id, false, "tee", undefined, undefined],
    ]);
  });
});

const KEY = "tskey-api-kABCDEF-0123456789abcdef";
const DEVICES = [
  { nodeId: "n1", name: "mac.tail1234.ts.net", hostname: "Mac", os: "macOS", connectedToControl: true },
  { nodeId: "n2", name: "phone.tail1234.ts.net", hostname: "Phone", os: "iOS", connectedToControl: true },
  { nodeId: "n3", name: "tablet.tail1234.ts.net", hostname: "Tablet", os: "android", connectedToControl: true },
  { nodeId: "n4", name: "box.tail1234.ts.net", hostname: "box", os: "linux", lastSeen: "2020-01-01T00:00:00Z" },
  { nodeId: "n5", name: "odd.ts.net.evil.com", hostname: "odd", os: "linux", connectedToControl: true },
];

describe("website worker", () => {
  const assets = { fetch: async (request: Request) => new Response("<html>", { headers: { "Content-Type": request.url.endsWith(".js") ? "text/javascript" : "text/html" } }) };
  const ask = (path: string, init?: RequestInit) => worker.fetch(new Request(SITE + path, init), { ASSETS: assets });
  const askDevices = (apiKey: unknown, origin = SITE) =>
    ask("/api/tailscale/devices", { method: "POST", headers: { "Content-Type": "application/json", Origin: origin }, body: JSON.stringify({ apiKey }) });

  test("puts strict headers on pages, files, answers and errors", async () => {
    for (const path of ["/", "/assets/app.js", "/api/tailscale/devices", "/api/threads"]) {
      const { headers } = await ask(path);
      const policy = headers.get("Content-Security-Policy")!;
      expect(policy).toContain("connect-src 'self' https://router.norfbay.ai https://api.github.com https://raw.githubusercontent.com https://*.ts.net https://*.ts.net:* http://127.0.0.1:* http://localhost:* wss://*.ts.net");
      expect(policy).toContain("script-src 'self' 'wasm-unsafe-eval';");
      expect(policy).toContain("frame-ancestors 'none'");
      expect(headers.get("X-Frame-Options")).toBe("DENY");
      expect(headers.get("Referrer-Policy")).toBe("no-referrer");
      expect(headers.get("Permissions-Policy")).toBe("camera=(), geolocation=(), microphone=(self)");
      expect(headers.get("Strict-Transport-Security")).toContain("max-age=");
      // The stricter "same-origin" would cut the router's account page off from the page that opened it.
      expect(headers.get("Cross-Origin-Opener-Policy")).toBe("same-origin");
      expect(headers.get("X-Content-Type-Options")).toBe("nosniff");
      expect(headers.get("Set-Cookie")).toBeNull();
    }
  });

  test("serves the frame for what a model draws, with the policy that a computer gives it", async () => {
    const answer = await ask("/api/visual");
    const policy = answer.headers.get("Content-Security-Policy")!;
    expect(policy).toStartWith("sandbox allow-scripts; default-src 'none'");
    expect(answer.headers.get("X-Frame-Options")).toBe("SAMEORIGIN");
    const computer = readFileSync(new URL("../../../../../crates/nb-daemon/src/delivery.rs", import.meta.url), "utf8");
    expect(/UNTRUSTED_PAGE_POLICY: &str = "([^"]+)"/.exec(computer)![1].replace(/\\\n\s*/g, "")).toBe(policy);
    expect(/const PAGE: &str = r#"([\s\S]+?)"#/.exec(computer)![1]).toBe(await answer.text());
    expect((await ask("/")).headers.get("Content-Security-Policy")).toContain("frame-src 'self' blob: data:;");
  });

  test("caches built files, but never a page standing in for a missing one", async () => {
    expect((await ask("/assets/app.js")).headers.get("Cache-Control")).toContain("immutable");
    expect((await ask("/assets/old.css")).status).toBe(404);
    expect((await ask("/")).headers.get("Cache-Control")).toBe("no-cache");
    expect((await ask("/", { method: "POST" })).status).toBe(405);
    const unknown = await ask("/api/threads");
    expect([unknown.status, await unknown.json()]).toEqual([404, { error: "API route not found" }]);
  });

  test("lists computers once with the key, leaving out phones and odd addresses", async () => {
    answer = () => Response.json({ devices: DEVICES });
    const response = await askDevices(KEY);
    const { machines } = (await response.json()) as { machines: DiscoveredTailscaleMachine[] };
    expect(machines.map(({ name, url, online, nbCodeStatus }) => [name, url, online, nbCodeStatus])).toEqual([
      ["mac", MACHINE, true, "checking"],
      ["box", "https://box.tail1234.ts.net", false, "unreachable"],
    ]);
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expect(calls).toHaveLength(1);
    expect(calls[0].url).toBe("https://api.tailscale.com/api/v2/tailnet/-/devices");
    expect(calls[0].headers.get("Authorization")).toBe(`Bearer ${KEY}`);
  });

  test("asks Tailscale nothing for a bad key, another site or an oversized request", async () => {
    for (const bad of ["tskey-auth-abc123456789", "tskey-api-", `${KEY}\r\nX: y`, `tskey-api-${"a".repeat(2000)}`, 42, null]) {
      expect([400, 413]).toContain((await askDevices(bad)).status);
    }
    expect((await askDevices(KEY, "https://evil.com")).status).toBe(403);
    expect((await ask("/api/tailscale/devices", { method: "POST", body: "null" })).status).toBe(403);
    expect((await ask("/api/tailscale/devices")).status).toBe(404);
    expect(calls).toEqual([]);
  });

  test("never logs the key or repeats it in an error", async () => {
    const logged: unknown[] = [];
    const real = { ...console };
    for (const level of ["log", "info", "warn", "error", "debug"] as const) console[level] = (...parts: unknown[]) => void logged.push(...parts);
    try {
      for (const status of [302, 401, 403, 429, 500]) {
        answer = () => new Response(`bad key ${KEY}`, { status, headers: { "X-Echo": KEY } });
        const response = await askDevices(KEY);
        expect(response.ok).toBe(false);
        expect((await response.text()) + JSON.stringify([...response.headers])).not.toContain("tskey-api-k");
      }
      answer = () => {
        throw new Error(KEY);
      };
      expect(await (await askDevices(KEY)).text()).not.toContain(KEY);
    } finally {
      Object.assign(console, real);
    }
    expect(logged).toEqual([]);
  });
});

describe("finding and opening computers", () => {
  const machine: DiscoveredTailscaleMachine = { id: "n1", name: "mac", hostname: "Mac", dnsName: "mac.tail1234.ts.net", url: MACHINE, os: "macOS", online: true, nbCodeStatus: "checking" };

  test("the key goes only to this website, and unsafe addresses in the answer are dropped", async () => {
    answer = () => Response.json({ machines: [machine, { ...machine, url: "https://evil.com" }] });
    expect(await discoverMachinesWithTailscaleKey(` ${KEY} `)).toEqual([machine]);
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({ url: "/api/tailscale/devices", method: "POST", body: JSON.stringify({ apiKey: KEY }) });
    answer = () => Response.json({ error: "Tailscale is busy." }, { status: 429 });
    expect(await failure(() => discoverMachinesWithTailscaleKey(KEY))).toBe("Tailscale is busy.");
  });

  test("a computer is ready at whichever address answers, and says so as soon as it does", async () => {
    const status = async (answers: string[]) => {
      answer = ({ url }) => {
        if (answers.includes(url)) return new Response(null);
        throw new TypeError("refused");
      };
      const updates: string[] = [];
      const [checked] = await probeTailscaleMachines([machine], (update) => updates.push(update.nbCodeStatus));
      expect(updates).toEqual([checked.nbCodeStatus]);
      return [checked.nbCodeStatus, checked.url];
    };
    expect(await status([`${MACHINE}/`])).toEqual(["ready", MACHINE]);
    expect(await status([`${MACHINE}/`, `${MACHINE}:7337/`])).toEqual(["ready", `${MACHINE}:7337`]);
    expect(await status([])).toEqual(["needs_serve", MACHINE]);
    calls = [];
    expect((await probeTailscaleMachines([{ ...machine, online: false }]))[0].nbCodeStatus).toBe("unreachable");
    expect(calls).toEqual([]);
  });

  test("a connected computer lists the others by name, leaving out phones, odd addresses and other people's", async () => {
    const peer = { hostname: "Studio Mac", dns_name: "Studio.tail1234.ts.net.", os: "macOS", online: true, same_owner: true };
    answer = () => Response.json({ connected: true, peers: [peer, { ...peer, same_owner: false }, { ...peer, online: false }, { ...peer, os: "iOS" }, { ...peer, dns_name: "mac.ts.net.evil.com" }, { ...peer, dns_name: "" }] });
    const listed = await listMachinesFromComputer();
    expect(listed.map(({ name, url, nbCodeStatus }) => [name, url, nbCodeStatus])).toEqual([
      ["studio", "https://studio.tail1234.ts.net", "checking"],
      ["studio", "https://studio.tail1234.ts.net", "unreachable"],
    ]);
    answer = () => Response.json({ connected: false, peers: [] });
    expect(await failure(listMachinesFromComputer)).toContain("Turn on Tailscale");
  });
});

test("a saved pairing is tested before it is used, and a computer that is off says so", async () => {
  const saved = saveMachine({ label: "Mac", url: MACHINE, pairToken: TOKEN, source: "pair_link" });
  expect(await pairingWorks(saved)).toBe(true);
  answer = () => Response.json({}, { status: 401 });
  expect(await pairingWorks(saved)).toBe(false);
  // With web access off the browser hides the answer, but something is there.
  answer = ({ init }) => {
    if (init.mode !== "no-cors") throw new TypeError("blocked");
    return new Response(null);
  };
  expect(await pairingWorks(saved)).toBe(false);
  answer = () => {
    throw new TypeError("refused");
  };
  expect(await failure(() => pairingWorks(saved))).toContain("didn't answer");
  expect(await pairingWorks({ ...saved, pairToken: undefined })).toBe(false);
});

describe("one wallet for the website and its computer", () => {
  const status = { configured: true, routerUrl: ROUTER, balance: { accountId: "0f".repeat(16), balanceUsd: 5, checkoutUrls: {} } };
  beforeEach(() => {
    answer = ({ url }) => {
      if (url.startsWith(ROUTER)) return Response.json(url.endsWith("/attestation") ? PROOFS : { user_id: "acct1", balanceUsd: "5" });
      return Response.json(status);
    };
  });

  test("a key added on the computer also works in this browser, and stays when the computer forgets it", async () => {
    const bridge = createSharedWalletBridge();
    await bridge.importAccountKey(ACCOUNT_KEY);
    await settle();
    expect(savedAccountKey(ROUTER)).toBe(ACCOUNT_KEY);
    await bridge.disconnectLocalKey();
    expect(calls.at(-1)).toMatchObject({ method: "DELETE", url: "/api/nbrouter/key" });
    expect(savedAccountKey(ROUTER)).toBe(ACCOUNT_KEY);
  });

  test("another account in this browser is never replaced", async () => {
    const other = ACCOUNT_KEY.replaceAll("0f", "ab");
    await createBrowserWalletBridge(ROUTER).importAccountKey(other);
    const bridge = createSharedWalletBridge();
    await bridge.importAccountKey(ACCOUNT_KEY);
    await settle();
    expect(savedAccountKey(ROUTER)).toBe(other);
  });

  test("a router that never answers this browser doesn't hold back the computer", async () => {
    const normal = answer;
    answer = (call) => (call.url.startsWith(ROUTER) ? new Promise<Response>(() => undefined) : normal(call));
    expect((await createSharedWalletBridge().importAccountKey(ACCOUNT_KEY)).configured).toBe(true);
  });
});
