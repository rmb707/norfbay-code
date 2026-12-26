/**
 * Encrypts a chat request in this browser for NEAR's protected machines that run the model, and opens the reply. The
 * router and NEAR's gateway pass both on without being able to read them. The form is NEAR's encryption version 4 with
 * Ed25519 keys: https://github.com/nearai/inference-proxy/blob/main/docs/e2ee.md. Must match crates/nb-providers/src/machine_seal.rs.
 */
import { xchacha20poly1305 } from "@noble/ciphers/chacha";
import MACHINES from "../../../../crates/nb-providers/src/sealed_machines.json";

/**
 * The machines that run one model. They share a key, which we checked against the chip makers' proof of their
 * hardware. The keys ship with the app. One from the router would prove nothing: it could send its own.
 */
export interface SealedMachine {
  /** The model's name at the router. */
  id: string;
  /** The model's name at the provider. */
  model: string;
  /** The Ed25519 key in the hardware proof. */
  key: string;
  /** The same key as X25519, which is what encryption takes. */
  sealKey: string;
  /** The model that takes over when this one doesn't answer. */
  backup: string;
}

export const sealedMachine = (id: string): SealedMachine | undefined => MACHINES.find((machine) => machine.id === id);

export interface SealedChat {
  headers: Record<string, string>;
  body: { model: string; stream: true; encrypted_request: string };
  open: ReplyOpener;
}

export class SealError extends Error {}

const PATH = "/v1/chat/completions";
/** NEAR's number for Ed25519 keys. */
const SUITE = 2;
const STREAMED = 1;
const EVENT = 2;
const END = 3;
const ABORT = 4;

const utf8 = (text: string): Uint8Array<ArrayBuffer> => Uint8Array.from(new TextEncoder().encode(text));
const random = (length: number) => crypto.getRandomValues(new Uint8Array(length));
const toHex = (bytes: Uint8Array) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");

function fromHex(text: string): Uint8Array<ArrayBuffer> {
  if (text.length % 2 || /[^0-9a-f]/i.test(text)) throw new SealError("The reply is damaged.");
  return Uint8Array.from({ length: text.length / 2 }, (_, at) => parseInt(text.slice(at * 2, at * 2 + 2), 16));
}

/** Joins texts, bytes and single numbers. */
function join(...parts: (string | number | Uint8Array)[]): Uint8Array<ArrayBuffer> {
  const pieces = parts.map((part) => (typeof part === "string" ? utf8(part) : typeof part === "number" ? Uint8Array.of(part) : part));
  const joined = new Uint8Array(pieces.reduce((length, piece) => length + piece.length, 0));
  let at = 0;
  for (const piece of pieces) {
    joined.set(piece, at);
    at += piece.length;
  }
  return joined;
}

function bigEndian(value: number, bytes: 4 | 8): Uint8Array<ArrayBuffer> {
  const view = new DataView(new ArrayBuffer(8));
  view.setBigUint64(0, BigInt(value));
  return new Uint8Array(view.buffer).slice(8 - bytes);
}

/** Padding hides the exact length. Bigger messages get bigger steps. */
export function paddedLength(length: number, block: number): number {
  const exponent = 31 - Math.clz32(length);
  const step = 2 ** Math.max(0, exponent - (32 - Math.clz32(exponent)));
  const padded = Math.max(Math.ceil(length / step) * step, block);
  return Math.ceil(padded / block) * block;
}

async function deriveKey(secret: Uint8Array<ArrayBuffer>, salt: Uint8Array<ArrayBuffer>, info: Uint8Array<ArrayBuffer>): Promise<Uint8Array> {
  const base = await crypto.subtle.importKey("raw", secret, "HKDF", false, ["deriveBits"]);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info }, base, 256));
}

/**
 * Encrypts `payload` for the machine. Every call uses new keys, so requests can't be linked by them. The machine refuses
 * one that it has seen before or that is older than 5 minutes.
 */
export async function sealChat(payload: object, machine: SealedMachine): Promise<SealedChat> {
  const [oneTime, replyPair, recipient] = await Promise.all([
    crypto.subtle.generateKey({ name: "X25519" }, false, ["deriveBits"]) as Promise<CryptoKeyPair>,
    crypto.subtle.generateKey({ name: "Ed25519" }, false, ["sign", "verify"]) as Promise<CryptoKeyPair>,
    crypto.subtle.importKey("raw", fromHex(machine.sealKey), { name: "X25519" }, false, []),
  ]).catch(() => {
    throw new SealError("This browser is too old to encrypt your message, so nothing was sent. Update it or use another one.");
  });
  const [shared, oneTimeKey, replyKey] = (
    await Promise.all([
      crypto.subtle.deriveBits({ name: "X25519", public: recipient }, oneTime.privateKey, 256),
      crypto.subtle.exportKey("raw", oneTime.publicKey),
      crypto.subtle.exportKey("raw", replyPair.publicKey),
    ])
  ).map((bytes) => new Uint8Array(bytes));

  const requestId = random(16);
  const inner = utf8(JSON.stringify({ ...payload, model: machine.model, stream: true }));
  const frame = join(4, bigEndian(Math.floor(Date.now() / 1000), 8), requestId, bigEndian(inner.length, 4), inner);
  const padded = new Uint8Array(paddedLength(frame.length, 256));
  padded.set(frame);

  const nonce = random(24);
  const bound = join("nearai-e2ee-request-v4", SUITE, replyKey, 0, PATH, 0, machine.model, 0, STREAMED);
  const key = await deriveKey(shared, new Uint8Array(), utf8("ed25519_encryption"));
  const sealed = xchacha20poly1305(key, nonce, bound).encrypt(padded);
  return {
    headers: {
      "X-Encryption-Version": "4",
      "X-Signing-Algo": "ed25519",
      "X-Model-Pub-Key": machine.key,
      "X-Client-Pub-Key": toHex(replyKey),
    },
    body: { model: machine.model, stream: true, encrypted_request: toHex(join(oneTimeKey, nonce, sealed)) },
    open: new ReplyOpener(shared, replyKey, requestId),
  };
}

/** Opens the pieces of one reply in their order. A piece that was changed, repeated, left out or made up throws. */
export class ReplyOpener {
  private salt: string | null = null;
  private key: Uint8Array | null = null;
  private seen = 0;
  /** The machine itself said that the reply is whole. */
  complete = false;

  constructor(
    private readonly shared: Uint8Array<ArrayBuffer>,
    private readonly replyKey: Uint8Array<ArrayBuffer>,
    private readonly requestId: Uint8Array<ArrayBuffer>,
  ) {}

  /** The text of one piece, or null when it only says that the reply ended. */
  async piece(data: string): Promise<string | null> {
    const outer = JSON.parse(data) as Record<string, unknown>;
    if (this.complete) throw new SealError("The reply went on after its end.");
    if (typeof outer.encrypted_event === "string") {
      const text = await this.unseal(outer.encrypted_event, EVENT);
      this.seen += 1;
      return text;
    }
    if (typeof outer.encrypted_end === "string") {
      const { chunk_count: count } = JSON.parse(await this.unseal(outer.encrypted_end, END)) as { chunk_count?: number };
      if (count !== this.seen) throw new SealError("Part of the reply is missing.");
      this.complete = true;
      return null;
    }
    if (typeof outer.encrypted_abort === "string") {
      const { error } = JSON.parse(await this.unseal(outer.encrypted_abort, ABORT)) as { error?: { message?: string } };
      throw new SealError(error?.message || "The model stopped with an error.");
    }
    // Anyone on the way could have written this.
    throw new SealError("The reply isn't encrypted, so it was dropped.");
  }

  private async unseal(hex: string, kind: number): Promise<string> {
    const blob = fromHex(hex);
    const salt = blob.slice(0, 16);
    if (this.salt !== null && this.salt !== toHex(salt)) throw new SealError("The reply is damaged.");
    this.key ??= await deriveKey(this.shared, salt, join("nearai-e2ee-response-key-v4", SUITE, this.replyKey, 0, this.requestId));
    const isLast = kind === EVENT ? 0 : 1;
    const bound = join(
      ...["nearai-e2ee-response-v4", SUITE, this.replyKey, 0, this.requestId, 0, salt, 0, PATH, 0, STREAMED, 0, kind, 0],
      ...[bigEndian(this.seen, 8), isLast],
    );
    let frame: Uint8Array;
    try {
      frame = xchacha20poly1305(this.key, blob.subarray(16, 40), bound).decrypt(blob.subarray(40));
    } catch {
      throw new SealError("The reply is damaged.");
    }
    this.salt ??= toHex(salt);
    const length = new DataView(frame.buffer, frame.byteOffset).getUint32(0);
    return new TextDecoder("utf-8", { fatal: true }).decode(frame.subarray(4, 4 + length));
  }
}
