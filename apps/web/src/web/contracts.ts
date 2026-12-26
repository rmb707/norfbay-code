/**
 * Shared TypeScript contracts unifying NB Code Desktop (`nbd`) and NB Code Web (`code.norfbay.ai`)
 * with NBRouter (`router.norfbay.ai`) and Tailscale Sign-In -> Machine Discovery -> Direct Launch.
 */
import type { MachineVerdict } from "./machineProof";

export type PrivacyTier = "tee" | "zdr" | "standard";

export type HostedMode = "desktop" | "tailscale_paired" | "norfbay_linked" | "cloud_standalone";

export interface LinkOnlineHost {
  id: string;
  name: string;
}

export interface NorfBayWaitingDevice {
  id: string;
  name: string;
  code: string;
  asked_at: string;
}

export interface NorfBayAllowedDevice {
  id: string;
  name: string;
  allowed_at: string;
  last_seen: string | null;
  online: boolean;
}

export interface NorfBayAccountState {
  /** Whether someone can sign in at all. */
  offered: boolean;
  signed_in: boolean;
  name: string | null;
  email: string | null;
  link: {
    on: boolean;
    state: "off" | "connecting" | "online" | "problem";
    problem: string | null;
  };
  waiting: NorfBayWaitingDevice[];
  devices: NorfBayAllowedDevice[];
}

export interface SavedMachine {
  id: string;
  label: string;
  /** Exact HTTPS `https://<name>.tailXXXX.ts.net` or local `http://127.0.0.1:7337` URL. */
  url: string;
  os?: string;
  /** Optional pairing token when explicitly paired for embedded cross-origin mode. */
  pairToken?: string;
  /** How this machine was added. */
  source: "tailscale" | "local" | "pair_link" | "manual";
  lastConnectedAt?: string;
}

export interface DiscoveredTailscaleMachine {
  id: string;
  name: string;
  hostname: string;
  dnsName: string;
  /** Direct HTTPS Tailscale Serve URL (`https://<dnsName>`). */
  url: string;
  os: string;
  /** Whose computer it is, when the list can hold other people's. */
  owner?: string;
  online: boolean;
  lastSeen?: string;
  /** Live probe result when checking whether NB Code is listening on this machine. */
  nbCodeStatus: "checking" | "ready" | "needs_serve" | "unreachable";
  nbCodeVersion?: string;
}

export interface DaemonWebAccessState {
  enabled: boolean;
  allowedOrigin: string;
  tailscaleUrl: string | null;
  tailscaleServeActive: boolean;
  activeTokens: Array<{
    id: string;
    label: string;
    scopes: string[];
    createdAt: string;
    expiresAt: string;
    lastUsedAt: string | null;
  }>;
}

export interface CreatedPairToken {
  id: string;
  label: string;
  token: string;
  expiresAt: string;
  pairUrl: string | null;
}

export interface NBRouterModel {
  id: string;
  name: string;
  provider?: string;
  privacyTier: PrivacyTier;
  uncensored: boolean;
  available: boolean;
  contextWindow?: number;
  inputUsdPer1M?: number;
  outputUsdPer1M?: number;
}

export interface NBRouterBalance {
  accountId: string;
  balanceUsd: number;
  balanceMicroCents?: number;
  lifetimeDepositedUsd?: number;
  lifetimeSpentUsd?: number;
  topupCode: string | null;
  checkoutUrls: Record<string, string>;
}

export interface NBRouterUsageReceipt {
  id: string;
  createdAt: string;
  model: string;
  provider: string;
  privacyTier: PrivacyTier;
  attested: boolean;
  promptTokens: number;
  completionTokens: number;
  totalCostUsd: number;
}

export interface NBRouterStatus {
  configured: boolean;
  routerUrl: string;
  keyPrefix?: string | null;
  balance?: NBRouterBalance | null;
}

export interface NBRouterChatMessage {
  role: "system" | "user" | "assistant";
  content: string;
}

export interface NBRouterStreamEvent {
  /** `checking`: the model's machines have to prove what they are before anything is sent to them. */
  type: "checking" | "delta" | "reasoning" | "meta" | "done" | "error";
  text?: string;
  model?: string;
  provider?: string;
  privacyTier?: PrivacyTier;
  ledgerId?: string;
  /** What the machines that wrote the reply have proven. */
  proof?: MachineVerdict;
  error?: string;
}

/**
 * Unified Wallet & Router backend adapter implemented by BOTH:
 * - Desktop / Tailscale-Paired mode (proxies through local `nbd` Keychain `/api/nbrouter/*`)
 * - Cloud Standalone mode (talks directly to `https://router.norfbay.ai` with browser key)
 */
export interface NBRouterWalletBridge {
  mode: "daemon_keychain" | "browser_direct";
  getStatus(): Promise<NBRouterStatus>;
  setRouterUrl(url: string): Promise<void>;
  importAccountKey(accountKey: string): Promise<NBRouterStatus>;
  /** Browser-only helper to reveal the locally stored key on explicit user click. Returns null in daemon Keychain mode. */
  revealAccountKey?(): Promise<string | null>;
  disconnectLocalKey(): Promise<void>;
  redeemVoucher(code: string): Promise<{ creditedUsd: number; balanceUsd: number }>;
  listReceipts(): Promise<NBRouterUsageReceipt[]>;
}
