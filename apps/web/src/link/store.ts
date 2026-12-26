/**
 * Holds this browser's non-extractable identity key and the keys of computers it has verified.
 * IndexedDB stores live CryptoKey objects directly so the private key can never be exported.
 */
import { asBuffer } from "./bytes";

export interface BrowserIdentity {
  privateKey: CryptoKey;
  publicKey: CryptoKey;
  publicRaw: Uint8Array<ArrayBuffer>;
}

export interface PinnedLinkHost {
  id: string;
  name: string;
  publicKey: Uint8Array<ArrayBuffer>;
  pinnedAt: string;
}

export interface LinkKeyStore {
  getIdentity(): Promise<BrowserIdentity>;
  getPinnedHost(id: string): Promise<PinnedLinkHost | null>;
  pinHost(host: { id: string; name: string; publicKey: Uint8Array }): Promise<PinnedLinkHost>;
  forgetPinnedHost(id: string): Promise<void>;
  listPinnedHosts(): Promise<PinnedLinkHost[]>;
}

const DB_NAME = "nb-link";
const DB_VERSION = 1;
const KEYS_STORE = "keys";
const HOSTS_STORE = "hosts";
const IDENTITY_RECORD_KEY = "identity";

export async function generateIdentityKeyPair(): Promise<BrowserIdentity> {
  const pair = await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign", "verify"],
  );
  const publicRaw = new Uint8Array(await crypto.subtle.exportKey("raw", pair.publicKey));
  return { privateKey: pair.privateKey, publicKey: pair.publicKey, publicRaw };
}

function requestPromise<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("IndexedDB request failed"));
  });
}

function transactionDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new Error("IndexedDB transaction failed"));
    tx.onabort = () => reject(tx.error ?? new Error("IndexedDB transaction aborted"));
  });
}

/** `onGone` is called when the browser closes the database by itself, as phones do with a page in the background. */
function openLinkDb(onGone: () => void): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(DB_NAME, DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(KEYS_STORE)) db.createObjectStore(KEYS_STORE);
      if (!db.objectStoreNames.contains(HOSTS_STORE)) db.createObjectStore(HOSTS_STORE, { keyPath: "id" });
    };
    req.onsuccess = () => {
      const db = req.result;
      db.onclose = onGone;
      db.onversionchange = () => {
        db.close();
        onGone();
      };
      resolve(db);
    };
    req.onerror = () => reject(req.error ?? new Error("Could not open IndexedDB"));
  });
}

interface StoredIdentity {
  privateKey: CryptoKey;
  publicKey: CryptoKey;
  publicRaw: Uint8Array;
}

interface StoredHost {
  id: string;
  name: string;
  publicKey: Uint8Array;
  pinnedAt: string;
}

function normalizeIdentity(record: StoredIdentity | undefined): BrowserIdentity | null {
  if (!record?.privateKey || !record?.publicKey || !(record.publicRaw instanceof Uint8Array) || record.publicRaw.byteLength !== 65) {
    return null;
  }
  return {
    privateKey: record.privateKey,
    publicKey: record.publicKey,
    publicRaw: asBuffer(record.publicRaw),
  };
}

function normalizeHost(record: StoredHost | undefined): PinnedLinkHost | null {
  if (!record || typeof record.id !== "string" || typeof record.name !== "string" || !(record.publicKey instanceof Uint8Array) || record.publicKey.byteLength !== 65) {
    return null;
  }
  return {
    id: record.id,
    name: record.name,
    publicKey: asBuffer(record.publicKey),
    pinnedAt: typeof record.pinnedAt === "string" ? record.pinnedAt : "",
  };
}

/** IndexedDB-backed store safe to use concurrently from multiple tabs of the same browser. */
export class IndexedDbLinkKeyStore implements LinkKeyStore {
  private dbPromise: Promise<IDBDatabase> | null = null;

  private db(): Promise<IDBDatabase> {
    if (!this.dbPromise) {
      const opened = openLinkDb(() => {
        if (this.dbPromise === opened) this.dbPromise = null;
      });
      this.dbPromise = opened;
      opened.catch(() => {
        if (this.dbPromise === opened) this.dbPromise = null;
      });
    }
    return this.dbPromise;
  }

  /** Opens the database again when the browser closed it meanwhile. */
  private async transaction(store: string, mode: IDBTransactionMode): Promise<IDBTransaction> {
    try {
      return (await this.db()).transaction(store, mode);
    } catch {
      this.dbPromise = null;
      return (await this.db()).transaction(store, mode);
    }
  }

  async getIdentity(): Promise<BrowserIdentity> {
    const readTx = await this.transaction(KEYS_STORE, "readonly");
    const existing = normalizeIdentity(await requestPromise(readTx.objectStore(KEYS_STORE).get(IDENTITY_RECORD_KEY)));
    if (existing) return existing;

    // Generate outside the readwrite transaction because IndexedDB commits across async awaits.
    // Inside the serialized readwrite transaction, keep whichever key won if another tab raced us.
    const candidate = await generateIdentityKeyPair();
    const writeTx = await this.transaction(KEYS_STORE, "readwrite");
    const store = writeTx.objectStore(KEYS_STORE);
    const winner = await new Promise<BrowserIdentity>((resolve, reject) => {
      const getReq = store.get(IDENTITY_RECORD_KEY);
      getReq.onerror = () => reject(getReq.error ?? new Error("Failed to read identity key"));
      getReq.onsuccess = () => {
        const stored = normalizeIdentity(getReq.result as StoredIdentity | undefined);
        if (stored) {
          resolve(stored);
          return;
        }
        const putReq = store.put(candidate, IDENTITY_RECORD_KEY);
        putReq.onerror = () => reject(putReq.error ?? new Error("Failed to save identity key"));
        putReq.onsuccess = () => resolve(candidate);
      };
    });
    await transactionDone(writeTx);
    return winner;
  }

  async getPinnedHost(id: string): Promise<PinnedLinkHost | null> {
    const tx = await this.transaction(HOSTS_STORE, "readonly");
    return normalizeHost(await requestPromise(tx.objectStore(HOSTS_STORE).get(id)));
  }

  async pinHost(host: { id: string; name: string; publicKey: Uint8Array }): Promise<PinnedLinkHost> {
    if (host.publicKey.byteLength !== 65 || host.publicKey[0] !== 0x04) {
      throw new Error("Invalid host public key");
    }
    const record: PinnedLinkHost = {
      id: host.id,
      name: host.name,
      publicKey: asBuffer(host.publicKey),
      pinnedAt: new Date().toISOString(),
    };
    const tx = await this.transaction(HOSTS_STORE, "readwrite");
    tx.objectStore(HOSTS_STORE).put(record);
    await transactionDone(tx);
    return record;
  }

  async forgetPinnedHost(id: string): Promise<void> {
    const tx = await this.transaction(HOSTS_STORE, "readwrite");
    tx.objectStore(HOSTS_STORE).delete(id);
    await transactionDone(tx);
  }

  async listPinnedHosts(): Promise<PinnedLinkHost[]> {
    const tx = await this.transaction(HOSTS_STORE, "readonly");
    const all = (await requestPromise(tx.objectStore(HOSTS_STORE).getAll())) as StoredHost[];
    return all.flatMap((item) => {
      const normalized = normalizeHost(item);
      return normalized ? [normalized] : [];
    });
  }
}

/** In-memory store for unit tests and environments without IndexedDB. */
export class MemoryLinkKeyStore implements LinkKeyStore {
  private identityPromise: Promise<BrowserIdentity> | null;
  private readonly hosts = new Map<string, PinnedLinkHost>();

  constructor(initialIdentity?: BrowserIdentity) {
    this.identityPromise = initialIdentity ? Promise.resolve(initialIdentity) : null;
  }

  getIdentity(): Promise<BrowserIdentity> {
    if (!this.identityPromise) this.identityPromise = generateIdentityKeyPair();
    return this.identityPromise;
  }

  async getPinnedHost(id: string): Promise<PinnedLinkHost | null> {
    return this.hosts.get(id) ?? null;
  }

  async pinHost(host: { id: string; name: string; publicKey: Uint8Array }): Promise<PinnedLinkHost> {
    const record: PinnedLinkHost = {
      id: host.id,
      name: host.name,
      publicKey: asBuffer(host.publicKey),
      pinnedAt: new Date().toISOString(),
    };
    this.hosts.set(host.id, record);
    return record;
  }

  async forgetPinnedHost(id: string): Promise<void> {
    this.hosts.delete(id);
  }

  async listPinnedHosts(): Promise<PinnedLinkHost[]> {
    return [...this.hosts.values()];
  }
}

let defaultStore: LinkKeyStore | null = null;

export function getDefaultLinkKeyStore(): LinkKeyStore {
  if (!defaultStore) {
    defaultStore = typeof indexedDB !== "undefined" ? new IndexedDbLinkKeyStore() : new MemoryLinkKeyStore();
  }
  return defaultStore;
}
