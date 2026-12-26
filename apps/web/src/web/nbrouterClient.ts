/**
 * Talks to a private router straight from the browser: the wallet, the model list, encrypted chat
 * and speech to text. The account key stays in this browser's storage, one per router address, so
 * changing the address never sends an existing key to a different server.
 */
import { ProofError, proveMachines } from "./machineProof";
import { sealChat, SealError, sealedMachine, type SealedMachine } from "./machineSeal";
import type {
  NBRouterBalance,
  NBRouterChatMessage,
  NBRouterModel,
  NBRouterStatus,
  NBRouterStreamEvent,
  NBRouterUsageReceipt,
  NBRouterWalletBridge,
  PrivacyTier,
} from "./contracts";

export const DEFAULT_ROUTER_URL = "https://router.norfbay.ai";
const ROUTER_URL_KEY = "nb-router:url";
const ACCOUNT_KEY_PREFIX = "nb-router:key:";

/** The privacy levels the router knows. */
type RouterPrivacyTier = "sovereign" | "tee_e2ee" | "zdr_uncensored" | "zdr_speed";

// ---------------------------------------------------------------------------------------------
// Requests

/** A router address without a trailing slash, or null unless it is https (or this computer). */
export function normalizeRouterUrl(text: string): string | null {
  try {
    const url = new URL(text.trim());
    const local = url.hostname === "localhost" || url.hostname === "127.0.0.1";
    if (url.username || url.password || (url.protocol !== "https:" && !(local && url.protocol === "http:"))) return null;
    return `${url.origin}${url.pathname}`.replace(/\/+$/, "");
  } catch {
    return null;
  }
}

export class RouterError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code?: string,
  ) {
    super(message);
  }
}

const UPDATE_NEEDED = "This model moved to another machine. Update NB Code to use it again. Nothing was sent.";

const PLAIN_ERRORS: Record<string, string> = {
  invalid_api_key: "The router doesn't recognize this private key.",
  insufficient_credits: "Your balance is too low. Add money in your private wallet, then try again.",
  voucher_invalid_or_used: "That voucher isn't valid, or it was already used.",
  invalid_voucher: "That voucher isn't valid. Voucher codes start with nbv_",
  sealed_for_other_machine: UPDATE_NEEDED,
  no_stt_route: "Voice isn't available on this router right now.",
};

async function routerFailure(response: Response): Promise<RouterError> {
  const body = (await response.json().catch(() => null)) as { error?: { code?: string; message?: string } } | null;
  const { code, message } = body?.error ?? {};
  const text = (code && PLAIN_ERRORS[code]) || message || `The router couldn't do that (HTTP ${response.status}).`;
  return new RouterError(text, response.status, code);
}

interface RouterAccess {
  routerUrl: string;
  accountKey: string;
}

async function send(url: string, init?: RequestInit): Promise<Response> {
  try {
    return await fetch(url, { ...init, credentials: "omit", referrerPolicy: "no-referrer", redirect: "error" });
  } catch (error) {
    if (init?.signal?.aborted) throw error;
    throw new RouterError("Couldn't reach the router. Check your connection and its address.", 0);
  }
}

async function readRouter<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await send(url, init);
  if (!response.ok) throw await routerFailure(response);
  return (await response.json()) as T;
}

function accountRequest<T>({ routerUrl, accountKey }: RouterAccess, method: string, path: string, body?: unknown): Promise<T> {
  return readRouter<T>(`${routerUrl}/v1/${path}`, {
    method,
    headers: { Authorization: `Bearer ${accountKey}`, ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
}

/** Throws unless a router answers at this address. */
async function findRouter(routerUrl: string): Promise<void> {
  await readRouter(`${routerUrl}/v1/attestation`);
}

// ---------------------------------------------------------------------------------------------
// Wallet

export function savedRouterUrl(): string {
  return normalizeRouterUrl(localStorage.getItem(ROUTER_URL_KEY) ?? "") ?? DEFAULT_ROUTER_URL;
}

const accountKeySlot = (routerUrl: string) => ACCOUNT_KEY_PREFIX + new URL(routerUrl).origin;

export function savedAccountKey(routerUrl: string): string | null {
  return localStorage.getItem(accountKeySlot(routerUrl));
}

/** The router shows to people who have a key for it, and where this is switched on to try it. */
export const showsRouter = (hasKey: boolean) => hasKey || localStorage.getItem("nb-router:preview") === "on";

/** Enough of a key to recognize it, and nothing that helps guess the rest. */
const keyPrefix = (key: string) => `${key.slice(0, 14)}…`;

/** The router's tier in the words the app uses. Only attested hardware counts as `tee`. */
function toPrivacyTier(tier: string | null | undefined): PrivacyTier {
  if (tier === "tee_e2ee") return "tee";
  return tier === "sovereign" || tier === "zdr_uncensored" || tier === "zdr_speed" ? "zdr" : "standard";
}

interface RouterBalanceAnswer {
  user_id: string;
  topup_code?: string | null;
  checkout_urls?: Record<string, string>;
  balanceUsd: string;
  lifetimeDepositedUsd?: string;
  lifetimeSpentUsd?: string;
}

interface RouterUsageRecord {
  requestId: string;
  createdAt: string;
  routedModel: string;
  routedProvider: string;
  privacyTier: string;
  attestationVerified: boolean;
  promptTokens: string;
  completionTokens: string;
  billedCostUsd: string;
}

function toBalance(answer: RouterBalanceAnswer): NBRouterBalance {
  return {
    accountId: answer.user_id,
    balanceUsd: Number(answer.balanceUsd),
    lifetimeDepositedUsd: Number(answer.lifetimeDepositedUsd ?? 0),
    lifetimeSpentUsd: Number(answer.lifetimeSpentUsd ?? 0),
    topupCode: answer.topup_code ?? null,
    checkoutUrls: answer.checkout_urls ?? {},
  };
}

function toReceipt(record: RouterUsageRecord): NBRouterUsageReceipt {
  return {
    id: record.requestId,
    createdAt: record.createdAt,
    model: record.routedModel,
    provider: record.routedProvider,
    privacyTier: toPrivacyTier(record.privacyTier),
    attested: record.attestationVerified,
    promptTokens: Number(record.promptTokens),
    completionTokens: Number(record.completionTokens),
    totalCostUsd: Number(record.billedCostUsd),
  };
}

/** The private wallet for someone using the website without a computer. */
export function createBrowserWalletBridge(initialRouterUrl?: string): NBRouterWalletBridge {
  let routerUrl = normalizeRouterUrl(initialRouterUrl ?? "") ?? savedRouterUrl();

  const access = (): RouterAccess => {
    const accountKey = savedAccountKey(routerUrl);
    if (!accountKey) throw new Error("Add a private key first.");
    return { routerUrl, accountKey };
  };

  const getStatus = async (): Promise<NBRouterStatus> => {
    const accountKey = savedAccountKey(routerUrl);
    const balance =
      accountKey &&
      (await accountRequest<RouterBalanceAnswer>({ routerUrl, accountKey }, "GET", "billing/balance").then(toBalance, (error) => {
        // A key the router refuses still has to be shown, so it can be removed.
        if (error instanceof RouterError && error.status === 401) return null;
        throw error;
      }));
    return {
      configured: !!accountKey,
      routerUrl,
      keyPrefix: accountKey && keyPrefix(accountKey),
      balance: balance || null,
    };
  };

  return {
    mode: "browser_direct",
    getStatus,

    async setRouterUrl(url) {
      const next = normalizeRouterUrl(url);
      if (!next) throw new Error("Enter an address that starts with https://");
      await findRouter(next);
      localStorage.setItem(ROUTER_URL_KEY, next);
      routerUrl = next;
    },

    async importAccountKey(text) {
      const accountKey = text.trim();
      if (!/^nbr_(sub|acct)_[0-9a-f]{32}_[\w-]{32,128}$/.test(accountKey)) throw new Error("That isn't a whole private key. It starts with nbr_sub_");
      await accountRequest({ routerUrl, accountKey }, "GET", "billing/balance");
      localStorage.setItem(accountKeySlot(routerUrl), accountKey);
      return getStatus();
    },

    revealAccountKey: async () => savedAccountKey(routerUrl),

    async disconnectLocalKey() {
      localStorage.removeItem(accountKeySlot(routerUrl));
    },

    async redeemVoucher(code) {
      const answer = await accountRequest<{ amountUsd: string; newBalanceUsd: string }>(access(), "POST", "vouchers/redeem", {
        voucher_code: code.trim(),
      });
      return { creditedUsd: Number(answer.amountUsd), balanceUsd: Number(answer.newBalanceUsd) };
    },

    async listReceipts() {
      const { data } = await accountRequest<{ data: RouterUsageRecord[] }>(access(), "GET", "billing/usage");
      return data.map(toReceipt);
    },
  };
}

// ---------------------------------------------------------------------------------------------
// Models

interface RouterModelAnswer {
  id: string;
  owned_by: string;
  nbrouter: {
    uncensored?: boolean;
    context_window?: number;
    configured?: boolean;
    /** The machine's key. A model without one could be read on the way, so it isn't offered. */
    sealed?: { machine_key: string };
  };
}

/** The models that this app can encrypt for, with the prices a customer pays. A price the router doesn't give is left out. */
export async function fetchRouterModels(routerUrl: string): Promise<NBRouterModel[]> {
  type Price = { id: string; pricing: { inputPerMillionUsd: string; outputPerMillionUsd: string } };
  const [{ data }, { models: prices }] = await Promise.all([
    readRouter<{ data: RouterModelAnswer[] }>(`${routerUrl}/v1/models`),
    readRouter<{ models: Price[] }>(`${routerUrl}/v1/pricing`).catch(() => ({ models: [] as Price[] })),
  ]);
  const priceOf = new Map(prices.map(({ id, pricing }) => [id, pricing]));
  return data.flatMap(({ id, owned_by, nbrouter: about }) => {
    const machine = sealedMachine(id);
    if (!machine) return [];
    const price = priceOf.get(id);
    return {
      id,
      name: id.slice(id.indexOf("/") + 1),
      provider: owned_by,
      privacyTier: "tee",
      uncensored: about.uncensored ?? false,
      available: about.configured === true && about.sealed?.machine_key === machine.key,
      contextWindow: about.context_window,
      inputUsdPer1M: price && Number(price.inputPerMillionUsd),
      outputUsdPer1M: price && Number(price.outputPerMillionUsd),
    };
  });
}

// ---------------------------------------------------------------------------------------------
// Chat and voice

export interface EncryptedChatRequest extends RouterAccess {
  model: string;
  messages: NBRouterChatMessage[];
  signal?: AbortSignal;
}

/** Each line of an event stream, whatever pieces it arrives in. */
async function* eventLines(body: ReadableStream<Uint8Array>): AsyncGenerator<string> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  try {
    for (;;) {
      const { value, done } = await reader.read();
      pending += done ? `${decoder.decode()}\n` : decoder.decode(value, { stream: true });
      const lines = pending.split(/\r?\n/);
      pending = lines.pop() ?? "";
      yield* lines;
      if (done) return;
    }
  } finally {
    await reader.cancel().catch(() => undefined);
  }
}

interface ChatChunk {
  choices?: Array<{ delta?: { content?: string | null; reasoning_content?: string | null; reasoning?: string | null } }>;
}

const MAX_REPLY_TOKENS = 32_768;
/** The router's line at the end of a reply that it cut because the balance ran out. */
const CUT_NOTICE = ": cut at the token limit";
/** Machines remember recent prompts to answer sooner. This keeps ours apart from everyone else's. */
const cacheSalt = crypto.randomUUID();

/** Asks one machine, once it has proven itself. Throws when it doesn't answer. */
async function* askMachine(machine: SealedMachine, { routerUrl, accountKey, messages, signal }: EncryptedChatRequest): AsyncGenerator<NBRouterStreamEvent> {
  yield { type: "checking", model: machine.id };
  const proof = await proveMachines(routerUrl, machine.id, machine.key, async (nonce) => {
    const evidence = await send(`${routerUrl}/v1/machines/evidence?${new URLSearchParams({ model: machine.id, nonce })}`, {
      headers: { Authorization: `Bearer ${accountKey}` },
      signal,
    });
    if (!evidence.ok) throw await routerFailure(evidence);
    return new Uint8Array(await evidence.arrayBuffer());
  });
  const settings = { max_tokens: MAX_REPLY_TOKENS, stream_options: { include_usage: true, continuous_usage_stats: true }, store: false, cache_salt: cacheSalt };
  const sealed = await sealChat({ messages, ...settings }, machine);
  const response = await send(`${routerUrl}/v1/chat/completions`, {
    method: "POST",
    headers: { Authorization: `Bearer ${accountKey}`, "Content-Type": "application/json", "X-NB-Max-Tokens": String(MAX_REPLY_TOKENS), ...sealed.headers },
    body: JSON.stringify(sealed.body),
    signal,
  });
  if (!response.ok) throw await routerFailure(response);

  const receipt = {
    // Only this machine can have written a reply that opens, whatever the router says.
    model: machine.id,
    provider: response.headers.get("X-NB-Provider") ?? undefined,
    privacyTier: "tee",
    ledgerId: response.headers.get("X-NB-Ledger-ID") ?? undefined,
    proof,
  } as const;
  yield { type: "meta", ...receipt };
  for await (const line of eventLines(response.body ?? new ReadableStream({ start: (stream) => stream.close() }))) {
    if (line === CUT_NOTICE) throw new RouterError("Your balance ran out here. Add money in your private wallet, then ask it to go on.", 402);
    const data = line.startsWith("data:") ? line.slice(5).trim() : "";
    if (!data) continue;
    if (data === "[DONE]") break;
    const text = await sealed.open.piece(data);
    const delta = text === null ? undefined : (JSON.parse(text) as ChatChunk).choices?.[0]?.delta;
    const reasoning = delta?.reasoning_content ?? delta?.reasoning;
    if (reasoning) yield { type: "reasoning", text: reasoning };
    if (delta?.content) yield { type: "delta", text: delta.content };
  }
  if (!sealed.open.complete) throw new RouterError("The connection ended before the reply was complete.", 502);
  yield { type: "done", ...receipt };
}

/**
 * Sends a conversation that only the model's machine can read, and yields the reply as it arrives. It ends with `done`
 * or `error`, or with neither when `signal` stopped it. When the machine doesn't answer or doesn't prove what it is, its
 * backup gets the question, and `model` in the events says so.
 */
export async function* streamEncryptedChat(request: EncryptedChatRequest): AsyncGenerator<NBRouterStreamEvent> {
  const machine = sealedMachine(request.model);
  const backup = machine && sealedMachine(machine.backup);
  let answered = false;
  try {
    if (!machine) throw new RouterError(UPDATE_NEEDED, 409);
    for (const next of [machine, backup]) {
      if (!next) break;
      try {
        for await (const event of askMachine(next, request)) {
          answered ||= event.type !== "meta" && event.type !== "checking";
          yield event;
        }
        return;
      } catch (error) {
        const down = error instanceof ProofError || (error instanceof RouterError && (error.status >= 500 || error.code === "sealed_for_other_machine"));
        if (answered || !down || next === backup) throw error;
      }
    }
  } catch (error) {
    if (request.signal?.aborted) return;
    yield { type: "error", error: [RouterError, SealError, ProofError].some((kind) => error instanceof kind) ? (error as Error).message : "The connection was lost. Try again." };
  }
}

/** Turns a WAV recording into text. The router reads the audio, so only the https connection protects it. */
export async function transcribeWithRouter(recording: Blob, { routerUrl, accountKey }: RouterAccess): Promise<string> {
  const answer = await readRouter<{
    text?: string;
    results?: { channels?: Array<{ alternatives?: Array<{ transcript?: string }> }> };
  }>(`${routerUrl}/v1/audio/transcriptions`, {
    method: "POST",
    // Cloud voice is only offered at this level, and the router never goes below the one it is asked for.
    headers: { Authorization: `Bearer ${accountKey}`, "Content-Type": "audio/wav", "X-NB-Privacy-Tier": "zdr_speed" satisfies RouterPrivacyTier },
    body: recording,
  });
  return (answer.text ?? answer.results?.channels?.[0]?.alternatives?.[0]?.transcript ?? "").trim();
}
