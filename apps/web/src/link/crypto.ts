/**
 * NorfBay link handshake and encrypted framing (docs/link.md).
 *
 * Every session derives fresh AES-256-GCM keys from ephemeral P-256 ECDH bound to both devices'
 * long-term P-256 identity keys and the relay session id.
 */
import { asBuffer, concatBytes, encodeText, equalBytes, randomBytes, toBase64Url } from "./bytes";
import type { BrowserIdentity } from "./store";

export const HANDSHAKE_COMMIT = 0x01;
export const HANDSHAKE_HOST_HELLO = 0x02;
export const HANDSHAKE_GUEST_FINISH = 0x03;
export const HANDSHAKE_HOST_FINISH = 0x04;
export const PAYLOAD_ENCRYPTED = 0x05;

const COMMIT_LABEL = encodeText("nb-link commit");
const TRANSCRIPT_LABEL = encodeText("nb-link/1");
const GUEST_SIG_LABEL = encodeText("nb-link guest");
const HOST_SIG_LABEL = encodeText("nb-link host");
const KEY_G2H_INFO = encodeText("nb-link g2h");
const KEY_H2G_INFO = encodeText("nb-link h2g");
const CODE_INFO = encodeText("nb-link code");

const UNCOMPRESSED_P256_LEN = 65;
const SIGNATURE_LEN = 64;
const RANDOM_LEN = 32;
const SESSION_LEN = 16;
const MAX_COUNTER = 0xffffffffffffffffn;

export type HandshakeFailureCode =
  | "wrong_host_key"
  | "pinned_key_changed"
  | "bad_signature"
  | "bad_message"
  | "timeout";

export class LinkHandshakeError extends Error {
  constructor(
    readonly code: HandshakeFailureCode,
    message: string,
  ) {
    super(message);
    this.name = "LinkHandshakeError";
  }
}

export function isUncompressedP256(bytes: Uint8Array): boolean {
  return bytes.byteLength === UNCOMPRESSED_P256_LEN && bytes[0] === 0x04;
}

export async function sha256(data: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", asBuffer(data)));
}

/** A host id is `base64url(SHA-256(host identity key))`, without padding. */
export async function deriveHostId(hostIdentityKey: Uint8Array): Promise<string> {
  if (!isUncompressedP256(hostIdentityKey)) {
    throw new LinkHandshakeError("bad_message", "Invalid host public key.");
  }
  return toBase64Url(await sha256(hostIdentityKey));
}

export async function computeCommit(
  guestEphemeral: Uint8Array,
  guestIdentity: Uint8Array,
  r: Uint8Array,
): Promise<Uint8Array<ArrayBuffer>> {
  return sha256(concatBytes(COMMIT_LABEL, guestEphemeral, guestIdentity, r));
}

export async function computeTranscript(params: {
  session: Uint8Array;
  commit: Uint8Array;
  hostEphemeral: Uint8Array;
  hostIdentity: Uint8Array;
  guestEphemeral: Uint8Array;
  guestIdentity: Uint8Array;
  r: Uint8Array;
}): Promise<Uint8Array<ArrayBuffer>> {
  return sha256(
    concatBytes(
      TRANSCRIPT_LABEL,
      params.session,
      params.commit,
      params.hostEphemeral,
      params.hostIdentity,
      params.guestEphemeral,
      params.guestIdentity,
      params.r,
    ),
  );
}

export interface SessionSecrets {
  sharedSecret: Uint8Array<ArrayBuffer>;
  keyG2hRaw: Uint8Array<ArrayBuffer>;
  keyH2gRaw: Uint8Array<ArrayBuffer>;
  keyG2h: CryptoKey;
  keyH2g: CryptoKey;
  /** Six zero-padded digits, e.g. "875377". */
  code: string;
}

export async function deriveSessionSecrets(
  sharedSecret: Uint8Array,
  transcript: Uint8Array,
): Promise<SessionSecrets> {
  const ikm = await crypto.subtle.importKey("raw", asBuffer(sharedSecret), "HKDF", false, ["deriveBits"]);
  const salt = asBuffer(transcript);

  const [g2hBits, h2gBits, codeBits] = await Promise.all([
    crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info: KEY_G2H_INFO }, ikm, 256),
    crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info: KEY_H2G_INFO }, ikm, 256),
    crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt, info: CODE_INFO }, ikm, 32),
  ]);

  const keyG2hRaw = new Uint8Array(g2hBits);
  const keyH2gRaw = new Uint8Array(h2gBits);
  const codeView = new DataView(codeBits);
  const code = String(codeView.getUint32(0, false) % 1_000_000).padStart(6, "0");

  const [keyG2h, keyH2g] = await Promise.all([
    crypto.subtle.importKey("raw", keyG2hRaw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]),
    crypto.subtle.importKey("raw", keyH2gRaw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]),
  ]);

  return {
    sharedSecret: asBuffer(sharedSecret),
    keyG2hRaw,
    keyH2gRaw,
    keyG2h,
    keyH2g,
    code,
  };
}

export function formatVerificationCode(code: string): string {
  const digits = code.replace(/\D/g, "");
  return digits.length === 6 ? `${digits.slice(0, 3)} ${digits.slice(3)}` : code;
}

export function makeNonce(counter: bigint): Uint8Array<ArrayBuffer> {
  if (counter < 0n || counter > MAX_COUNTER) {
    throw new Error("Cipher counter exhausted");
  }
  const nonce = new Uint8Array(12);
  new DataView(nonce.buffer).setBigUint64(4, counter, false);
  return nonce;
}

export async function sealPayload(key: CryptoKey, counter: bigint, plaintext: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
  const cipher = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv: makeNonce(counter) }, key, asBuffer(plaintext)),
  );
  const payload = new Uint8Array(1 + cipher.byteLength);
  payload[0] = PAYLOAD_ENCRYPTED;
  payload.set(cipher, 1);
  return payload;
}

export async function openPayload(key: CryptoKey, counter: bigint, payload: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
  if (payload.byteLength < 1 + 16 || payload[0] !== PAYLOAD_ENCRYPTED) {
    throw new Error("Invalid encrypted frame");
  }
  const plain = await crypto.subtle.decrypt(
    { name: "AES-GCM", iv: makeNonce(counter) },
    key,
    asBuffer(payload.subarray(1)),
  );
  return new Uint8Array(plain);
}

/** Stateful directional AES-256-GCM cipher enforcing strictly monotonic counters. */
export class LinkCipher {
  private sendCounter = 0n;
  private recvCounter = 0n;

  constructor(
    private readonly sendKey: CryptoKey,
    private readonly recvKey: CryptoKey,
  ) {}

  async encrypt(plaintext: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
    const counter = this.sendCounter++;
    return sealPayload(this.sendKey, counter, plaintext);
  }

  async decrypt(payload: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
    const counter = this.recvCounter++;
    return openPayload(this.recvKey, counter, payload);
  }
}

export interface GuestHandshakeOptions {
  session: Uint8Array;
  expectedHostId: string;
  identity: BrowserIdentity;
  pinnedHostKey?: Uint8Array | null;
  /** Deterministic test overrides (omitted in production). */
  ephemeralOverride?: { privateKey: CryptoKey; publicRaw: Uint8Array };
  randomOverride?: Uint8Array;
}

export interface GuestHandshakeResult {
  hostIdentityKey: Uint8Array<ArrayBuffer>;
  transcript: Uint8Array<ArrayBuffer>;
  secrets: SessionSecrets;
  cipher: LinkCipher;
  code: string;
}

/**
 * Guest side of the 4-message handshake:
 *   1. `start()` -> payload `01 || commit`
 *   2. `handleHostHello(payload2)` -> payload `03 || Ge || Gi || r || sig`
 *   3. `handleHostFinish(payload4)` -> verified `GuestHandshakeResult`
 */
export class GuestHandshake {
  private readonly session: Uint8Array<ArrayBuffer>;
  private readonly expectedHostId: string;
  private readonly identity: BrowserIdentity;
  private readonly pinnedHostKey: Uint8Array<ArrayBuffer> | null;
  private readonly ephemeralOverride?: { privateKey: CryptoKey; publicRaw: Uint8Array };
  private readonly randomOverride?: Uint8Array;

  private stage: "init" | "await_hello" | "await_finish" | "done" | "failed" = "init";
  private ephemeralPriv: CryptoKey | null = null;
  private ephemeralPub: Uint8Array<ArrayBuffer> | null = null;
  private r: Uint8Array<ArrayBuffer> | null = null;
  private commit: Uint8Array<ArrayBuffer> | null = null;
  private hostEphemeral: Uint8Array<ArrayBuffer> | null = null;
  private hostIdentity: Uint8Array<ArrayBuffer> | null = null;
  private transcript: Uint8Array<ArrayBuffer> | null = null;

  constructor(options: GuestHandshakeOptions) {
    if (options.session.byteLength !== SESSION_LEN) {
      throw new LinkHandshakeError("bad_message", "Invalid session identifier.");
    }
    this.session = asBuffer(options.session);
    this.expectedHostId = options.expectedHostId;
    this.identity = options.identity;
    this.pinnedHostKey = options.pinnedHostKey ? asBuffer(options.pinnedHostKey) : null;
    this.ephemeralOverride = options.ephemeralOverride;
    this.randomOverride = options.randomOverride;
  }

  async start(): Promise<Uint8Array<ArrayBuffer>> {
    if (this.stage !== "init") throw new LinkHandshakeError("bad_message", "Handshake already started.");
    try {
      if (this.ephemeralOverride) {
        this.ephemeralPriv = this.ephemeralOverride.privateKey;
        this.ephemeralPub = asBuffer(this.ephemeralOverride.publicRaw);
      } else {
        const pair = await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]);
        this.ephemeralPriv = pair.privateKey;
        this.ephemeralPub = new Uint8Array(await crypto.subtle.exportKey("raw", pair.publicKey));
      }
      this.r = this.randomOverride ? asBuffer(this.randomOverride) : randomBytes(RANDOM_LEN);
      if (this.r.byteLength !== RANDOM_LEN || !isUncompressedP256(this.ephemeralPub)) {
        throw new LinkHandshakeError("bad_message", "Invalid ephemeral handshake state.");
      }
      this.commit = await computeCommit(this.ephemeralPub, this.identity.publicRaw, this.r);
      this.stage = "await_hello";
      return concatBytes(new Uint8Array([HANDSHAKE_COMMIT]), this.commit);
    } catch (error) {
      this.stage = "failed";
      throw error;
    }
  }

  async handleHostHello(payload: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
    if (this.stage !== "await_hello" || !this.commit || !this.ephemeralPub || !this.r) {
      this.stage = "failed";
      throw new LinkHandshakeError("bad_message", "Unexpected handshake message.");
    }
    try {
      if (payload.byteLength !== 1 + UNCOMPRESSED_P256_LEN * 2 || payload[0] !== HANDSHAKE_HOST_HELLO) {
        throw new LinkHandshakeError("bad_message", "Malformed host hello.");
      }
      const hostEphemeral = asBuffer(payload.subarray(1, 1 + UNCOMPRESSED_P256_LEN));
      const hostIdentity = asBuffer(payload.subarray(1 + UNCOMPRESSED_P256_LEN));
      if (!isUncompressedP256(hostEphemeral) || !isUncompressedP256(hostIdentity)) {
        throw new LinkHandshakeError("bad_message", "Invalid host key format.");
      }

      // Check a pinned host key before checking the host id hash so a changed key on a pinned
      // computer surfaces specifically as a key change instead of a generic mismatch.
      if (this.pinnedHostKey && !equalBytes(hostIdentity, this.pinnedHostKey)) {
        throw new LinkHandshakeError("pinned_key_changed", "This computer's identity key changed.");
      }
      const actualHostId = await deriveHostId(hostIdentity);
      if (actualHostId !== this.expectedHostId) {
        throw new LinkHandshakeError("wrong_host_key", "Host identity key does not match the requested computer.");
      }

      this.hostEphemeral = hostEphemeral;
      this.hostIdentity = hostIdentity;
      this.transcript = await computeTranscript({
        session: this.session,
        commit: this.commit,
        hostEphemeral,
        hostIdentity,
        guestEphemeral: this.ephemeralPub,
        guestIdentity: this.identity.publicRaw,
        r: this.r,
      });

      const sig = new Uint8Array(
        await crypto.subtle.sign(
          { name: "ECDSA", hash: "SHA-256" },
          this.identity.privateKey,
          concatBytes(GUEST_SIG_LABEL, this.transcript),
        ),
      );
      if (sig.byteLength !== SIGNATURE_LEN) {
        throw new LinkHandshakeError("bad_signature", "Unexpected signature length.");
      }
      this.stage = "await_finish";
      return concatBytes(new Uint8Array([HANDSHAKE_GUEST_FINISH]), this.ephemeralPub, this.identity.publicRaw, this.r, sig);
    } catch (error) {
      this.stage = "failed";
      throw error;
    }
  }

  async handleHostFinish(payload: Uint8Array): Promise<GuestHandshakeResult> {
    if (
      this.stage !== "await_finish" ||
      !this.ephemeralPriv ||
      !this.hostEphemeral ||
      !this.hostIdentity ||
      !this.transcript
    ) {
      this.stage = "failed";
      throw new LinkHandshakeError("bad_message", "Unexpected handshake finish.");
    }
    try {
      if (payload.byteLength !== 1 + SIGNATURE_LEN || payload[0] !== HANDSHAKE_HOST_FINISH) {
        throw new LinkHandshakeError("bad_message", "Malformed host finish.");
      }
      const hostSig = asBuffer(payload.subarray(1));
      const hostVerifyKey = await crypto.subtle.importKey(
        "raw",
        this.hostIdentity,
        { name: "ECDSA", namedCurve: "P-256" },
        false,
        ["verify"],
      );
      const valid = await crypto.subtle.verify(
        { name: "ECDSA", hash: "SHA-256" },
        hostVerifyKey,
        hostSig,
        concatBytes(HOST_SIG_LABEL, this.transcript),
      );
      if (!valid) {
        throw new LinkHandshakeError("bad_signature", "Host signature verification failed.");
      }

      const hostEcdhPub = await crypto.subtle.importKey(
        "raw",
        this.hostEphemeral,
        { name: "ECDH", namedCurve: "P-256" },
        false,
        [],
      );
      const sharedSecret = new Uint8Array(
        await crypto.subtle.deriveBits({ name: "ECDH", public: hostEcdhPub }, this.ephemeralPriv, 256),
      );
      const secrets = await deriveSessionSecrets(sharedSecret, this.transcript);
      const cipher = new LinkCipher(secrets.keyG2h, secrets.keyH2g);
      this.stage = "done";
      return {
        hostIdentityKey: this.hostIdentity,
        transcript: this.transcript,
        secrets,
        cipher,
        code: secrets.code,
      };
    } catch (error) {
      this.stage = "failed";
      if (error instanceof LinkHandshakeError) throw error;
      throw new LinkHandshakeError("bad_message", "Handshake key agreement failed.");
    }
  }
}
