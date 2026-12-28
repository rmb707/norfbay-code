import { Check, Copy, Download, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type AnchorHTMLAttributes, type ButtonHTMLAttributes, type InputHTMLAttributes, type ReactNode } from "react";
import { errorText } from "../api";
import { inMobileApp } from "../notices/device";
import type { NBRouterBalance, NBRouterStatus, NBRouterUsageReceipt, NBRouterWalletBridge } from "../web/contracts";
import { Modal } from "./Modal";
import { Segmented, SettingsGroup, SettingsRow } from "./SettingsRows";

const DEFAULT_ROUTER_URL = "https://router.norfbay.ai";
const REFILL_USD = [10, 25, 50];

type Tab = "account" | "receipts";
const TABS: ReadonlyArray<readonly [Tab, string]> = [
  ["account", "Account"],
  ["receipts", "Receipts"],
];

/** Whole cents normally; amounts under a dollar keep the digits that matter. */
export function formatUsd(amount: number): string {
  return new Intl.NumberFormat("en-US", {
    style: "currency",
    currency: "USD",
    minimumFractionDigits: 2,
    maximumFractionDigits: amount !== 0 && Math.abs(amount) < 1 ? 6 : 2,
  }).format(amount);
}

export function formatDate(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

type Tone = "primary" | "quiet" | "danger";
const TONES: Record<Tone, string> = {
  primary: "bg-[var(--accent)] text-[var(--accent-fg)] font-semibold hover:brightness-110",
  quiet: "border border-[var(--border-strong)] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]",
  danger: "border border-[var(--danger)]/40 bg-[var(--danger)]/10 font-medium text-[var(--danger)] hover:bg-[var(--danger)]/15",
};
const actionClass = (tone: Tone) =>
  `inline-flex min-h-8 touch:min-h-11 shrink-0 items-center justify-center gap-1.5 rounded-lg px-3 touch:px-3.5 text-[12px] transition disabled:opacity-40 ${TONES[tone]}`;

export function ActionButton({
  tone = "quiet",
  busy = false,
  disabled,
  type = "button",
  children,
  ...rest
}: { tone?: Tone; busy?: boolean } & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "className">) {
  return (
    <button type={type} disabled={disabled || busy} aria-busy={busy} className={actionClass(tone)} {...rest}>
      {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
      {children}
    </button>
  );
}

/** A button that opens another site in a new tab, or with `download` gives a file. */
export function ActionLink({
  tone = "quiet",
  download,
  children,
  ...rest
}: { tone?: Tone } & Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "className" | "target" | "rel">) {
  return (
    <a target={download ? undefined : "_blank"} rel="noreferrer" download={download} className={actionClass(tone)} {...rest}>
      {download && <Download className="h-3.5 w-3.5" />}
      {children}
      {!download && <ExternalLink className="h-3 w-3" />}
    </a>
  );
}

export function TextField({
  label,
  mono = false,
  ...rest
}: { label: string; mono?: boolean } & Omit<InputHTMLAttributes<HTMLInputElement>, "className">) {
  return (
    <label className="grid min-w-0 flex-1 basis-40 gap-1 text-[11px] text-[var(--fg-muted)]">
      <span>{label}</span>
      <input
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        autoComplete="off"
        className={`min-h-8 touch:min-h-11 w-full min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 text-[12.5px] text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] disabled:opacity-50 touch:text-base ${mono ? "font-mono" : ""}`}
        {...rest}
      />
    </label>
  );
}

export function CopyButton({ text, label = "Copy" }: { text: string; label?: string }) {
  const [result, setResult] = useState<"idle" | "copied" | "failed">("idle");
  useEffect(() => {
    if (result === "idle") return;
    const timer = window.setTimeout(() => setResult("idle"), 1800);
    return () => window.clearTimeout(timer);
  }, [result]);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setResult("copied");
    } catch {
      setResult("failed");
    }
  };
  return (
    <ActionButton onClick={() => void copy()}>
      {result === "copied" ? <Check className="h-3.5 w-3.5 text-[var(--success)]" /> : <Copy className="h-3.5 w-3.5" />}
      <span aria-live="polite">{result === "copied" ? "Copied" : result === "failed" ? "Couldn't copy" : label}</span>
    </ActionButton>
  );
}

/** A key, link or command to copy, shown in full. */
export function CopyLine({ text, label }: { text: string; label?: string }) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <code className="min-w-0 flex-1 basis-52 rounded-lg bg-[var(--bg)] px-3 py-2.5 font-mono text-[11.5px] break-all text-[var(--fg)] select-all">
        {text}
      </code>
      <CopyButton text={text} label={label} />
    </div>
  );
}

const NOTICE_TONES = {
  success: "border-[var(--success)]/40 bg-[var(--success)]/10 text-[var(--success)]",
  warning: "border-[var(--warning)]/40 bg-[var(--warning)]/10 text-[var(--warning)]",
  danger: "border-[var(--danger)]/40 bg-[var(--danger)]/10 text-[var(--danger)]",
};

export function Notice({ tone, children }: { tone: keyof typeof NOTICE_TONES; children: ReactNode }) {
  return (
    <div role={tone === "success" ? "status" : "alert"} className={`rounded-xl border px-3.5 py-2.5 text-[11.5px] leading-relaxed ${NOTICE_TONES[tone]}`}>
      {children}
    </div>
  );
}

export function Loading({ children }: { children: ReactNode }) {
  return (
    <div role="status" className="flex min-h-11 items-center gap-2 px-3.5 text-[12px] text-[var(--fg-subtle)]">
      <Loader2 className="h-3.5 w-3.5 animate-spin" />
      {children}
    </div>
  );
}

/** Runs one action at a time. The action may return a sentence to show when it worked. */
export function useAction() {
  const [busy, setBusy] = useState<string | null>(null);
  const [outcome, setOutcome] = useState<{ tone: "success" | "danger"; text: string } | null>(null);
  const run = useCallback(async (name: string, work: () => Promise<string | void>) => {
    setBusy(name);
    setOutcome(null);
    try {
      const text = await work();
      if (text) setOutcome({ tone: "success", text });
    } catch (error) {
      setOutcome({ tone: "danger", text: errorText(error) });
    } finally {
      setBusy(null);
    }
  }, []);
  return { busy, run, notice: outcome && <Notice tone={outcome.tone}>{outcome.text}</Notice> };
}

/** The address with no trailing slash, or null unless it is https (or this computer). */
function routerAddress(text: string): string | null {
  try {
    const url = new URL(text.trim());
    const local = url.hostname === "localhost" || url.hostname === "127.0.0.1";
    if (url.username || url.password || (url.protocol !== "https:" && !(local && url.protocol === "http:"))) return null;
    return `${url.origin}${url.pathname}`.replace(/\/+$/, "");
  } catch {
    return null;
  }
}

export function RouterAddressForm({ bridge, current, onSaved }: { bridge: NBRouterWalletBridge; current?: string; onSaved: () => Promise<void> }) {
  const saved = current || DEFAULT_ROUTER_URL;
  const [draft, setDraft] = useState<string | null>(null);
  const { busy, run, notice } = useAction();
  const text = draft ?? saved;
  const save = () =>
    run("save", async () => {
      const url = routerAddress(text);
      if (!url) throw new Error("Enter an address that starts with https://");
      await bridge.setRouterUrl(url);
      setDraft(null);
      await onSaved();
      return "Router address saved.";
    });
  return (
    <form
      data-router-address-form="true"
      className="space-y-2 px-3.5 py-3"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <div className="flex flex-wrap items-end gap-2">
        <TextField label="Router address" mono type="url" inputMode="url" value={text} placeholder={DEFAULT_ROUTER_URL} onChange={(event) => setDraft(event.target.value)} />
        <ActionButton type="submit" busy={busy === "save"} disabled={!text.trim() || text.trim() === saved}>
          Save
        </ActionButton>
      </div>
      <p className="text-[11px] text-[var(--fg-subtle)]">Your private key is sent to this address, so only use a router you trust.</p>
      {notice}
    </form>
  );
}

export function NBRouterWalletModal({
  open,
  ...props
}: {
  open: boolean;
  onClose: () => void;
  bridge: NBRouterWalletBridge;
  onBalanceChange?: (usd: number | null) => void;
}) {
  return open ? <WalletDialog {...props} /> : null;
}

/** Mounted only while open, so a key typed or shown here is forgotten on close. */
function WalletDialog({ onClose, bridge, onBalanceChange }: { onClose: () => void; bridge: NBRouterWalletBridge; onBalanceChange?: (usd: number | null) => void }) {
  const [status, setStatus] = useState<NBRouterStatus | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>("account");
  const report = useRef(onBalanceChange);
  report.current = onBalanceChange;

  const load = useCallback(async () => {
    try {
      const next = await bridge.getStatus();
      setStatus(next);
      setLoadError(null);
      report.current?.(next.configured ? (next.balance?.balanceUsd ?? null) : null);
    } catch (error) {
      setLoadError(errorText(error));
    }
  }, [bridge]);
  useEffect(() => {
    void load();
    // Checkout happens in another tab, so the new balance shows on the way back.
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [load]);

  return (
    <Modal title="Private wallet" onClose={onClose} wide>
      <div data-nbrouter-wallet="true" className="space-y-4">
        {loadError && (
          <Notice tone="danger">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span>{loadError}</span>
              <ActionButton onClick={() => void load()}>Try again</ActionButton>
            </div>
          </Notice>
        )}
        {!status && !loadError && <Loading>Checking your wallet…</Loading>}
        {status && !status.configured && <SetUp bridge={bridge} routerUrl={status.routerUrl} onImported={load} />}
        {status?.configured && (
          <>
            <div className="touch:[&_button]:min-h-11">
              <Segmented label="Wallet section" value={tab} options={TABS} onChange={setTab} />
            </div>
            {tab === "account" && <AccountTab bridge={bridge} status={status} onChanged={load} />}
            {tab === "receipts" && <ReceiptsTab bridge={bridge} />}
          </>
        )}
        {(status || loadError) && tab === "account" && (
          <SettingsGroup title="Router">
            <RouterAddressForm bridge={bridge} current={status?.routerUrl} onSaved={load} />
          </SettingsGroup>
        )}
      </div>
    </Modal>
  );
}

function SetUp({ bridge, routerUrl, onImported }: { bridge: NBRouterWalletBridge; routerUrl: string; onImported: () => Promise<void> }) {
  const [key, setKey] = useState("");
  const { busy, run, notice } = useAction();
  return (
    <>
      <div className="space-y-3">
        <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
          {inMobileApp()
            ? "Paste the key of your router account below. It has no name, email or password."
            : "An account has no name, email or password. Add credit on the router's own page, make a key there and paste it below. A key can only spend your credit."}
        </p>
        {!inMobileApp() && <ActionLink tone="primary" data-get-credit="true" href={`${routerUrl}/account`}>Get credit</ActionLink>}
      </div>
      <SettingsGroup title="Have a key?">
        <form
          className="flex flex-wrap items-end gap-2 px-3.5 py-3"
          onSubmit={(event) => {
            event.preventDefault();
            void run("import", async () => {
              await bridge.importAccountKey(key.trim());
              await onImported();
            });
          }}
        >
          <TextField label="Private key" mono type="password" value={key} placeholder="nbr_sub_…" data-private-key="true" onChange={(event) => setKey(event.target.value)} />
          <ActionButton type="submit" data-import-key="true" busy={!!busy} disabled={!key.trim() || !!busy}>
            Import key
          </ActionButton>
        </form>
      </SettingsGroup>
      {notice}
    </>
  );
}

/** Null when there is no link, or when a payment through it couldn't be matched to this account. */
function checkoutLink(balance: NBRouterBalance, amount: number): string | null {
  try {
    const url = new URL(balance.checkoutUrls[String(amount)]);
    if (url.protocol !== "https:") return null;
    if (!url.searchParams.has("client_reference_id")) {
      if (!balance.topupCode) return null;
      url.searchParams.set("client_reference_id", balance.topupCode);
    }
    return url.toString();
  } catch {
    return null;
  }
}

function AccountTab({ bridge, status, onChanged }: { bridge: NBRouterWalletBridge; status: NBRouterStatus; onChanged: () => Promise<void> }) {
  const [code, setCode] = useState("");
  const [shownKey, setShownKey] = useState<string | null>(null);
  const { busy, run, notice } = useAction();
  const balance = status.balance ?? null;
  const refills = balance ? REFILL_USD.flatMap((amount) => {
    const url = checkoutLink(balance, amount);
    return url ? [{ amount, url }] : [];
  }) : [];

  const redeem = () =>
    run("redeem", async () => {
      const text = code.trim();
      if (!text.startsWith("nbv_")) throw new Error("A voucher code starts with nbv_");
      const { creditedUsd } = await bridge.redeemVoucher(text);
      setCode("");
      await onChanged();
      return `${formatUsd(creditedUsd)} added to your balance.`;
    });

  return (
    <>
      <SettingsGroup>
        <div className="flex items-center justify-between gap-4 px-3.5 py-3">
          <div className="min-w-0">
            <div className="text-[11px] text-[var(--fg-muted)]">Balance</div>
            {balance ? (
              <div data-wallet-balance="true" className="text-[24px] font-semibold tracking-[-0.02em] tabular-nums text-[var(--fg)]">{formatUsd(balance.balanceUsd)}</div>
            ) : (
              <div className="text-[12.5px] text-[var(--fg-subtle)]">Not available right now</div>
            )}
          </div>
          <ActionButton busy={busy === "refresh"} disabled={!!busy} onClick={() => void run("refresh", onChanged)}>
            {busy !== "refresh" && <RefreshCw className="h-3.5 w-3.5" />}
            Refresh
          </ActionButton>
        </div>
        <SettingsRow
          label="Private key"
          hint={<span className="font-mono break-all">{shownKey ?? status.keyPrefix ?? "Saved"}</span>}
        >
          {bridge.mode === "daemon_keychain" ? (
            <span className="rounded-full bg-[var(--success)]/12 px-2 py-0.5 text-[11px] font-medium text-[var(--success)]">Stored in Keychain</span>
          ) : (
            <>
              <ActionButton
                data-reveal-key="true"
                disabled={!!busy}
                onClick={() => void run("reveal", async () => setShownKey(shownKey ? null : ((await bridge.revealAccountKey?.()) ?? null)))}
              >
                {shownKey ? "Hide" : "Show"}
              </ActionButton>
              {shownKey && <CopyButton text={shownKey} />}
            </>
          )}
        </SettingsRow>
        <SettingsRow label="Keys and payments" hint="Make or remove keys, and close your account, on the router's own page.">
          {!inMobileApp() && <ActionLink data-account-page="true" href={`${status.routerUrl}/account`}>Manage</ActionLink>}
        </SettingsRow>
      </SettingsGroup>

      {/* The app stores don't let an app sell credit, or take a code for it, so the apps show neither. */}
      {!inMobileApp() && (
        <SettingsGroup title="Add money" hint={refills.length ? "Stripe checkout opens in a new tab, and your balance updates when you come back. Stripe sees your email, payment details and a random reference." : undefined}>
          <div className="px-3.5 py-3">
            {refills.length ? (
              <div className="flex flex-wrap gap-2 tabular-nums">
                {refills.map(({ amount, url }) => (
                  <ActionLink key={amount} href={url}>${amount}</ActionLink>
                ))}
              </div>
            ) : (
              <p className="text-[12px] text-[var(--fg-subtle)]">{balance ? "This router doesn't take cards yet. Add money with a voucher code." : "Refresh your balance to add money by card."}</p>
            )}
          </div>
          <form
            className="flex flex-wrap items-end gap-2 px-3.5 py-3"
            onSubmit={(event) => {
              event.preventDefault();
              void redeem();
            }}
          >
            <TextField label="Voucher code" mono value={code} placeholder="nbv_…" onChange={(event) => setCode(event.target.value)} />
            <ActionButton type="submit" busy={busy === "redeem"} disabled={!code.trim() || !!busy}>
              Redeem
            </ActionButton>
          </form>
        </SettingsGroup>
      )}
      {notice}

      <SettingsGroup>
        <SettingsRow label="Disconnect from this device" hint="Removes your key from here. Your credit stays. To connect again you need this key or a new one.">
          <ConfirmButton
            label="Disconnect"
            name="this device"
            busy={busy === "disconnect"}
            disabled={!!busy}
            onConfirm={() =>
              void run("disconnect", async () => {
                await bridge.disconnectLocalKey();
                await onChanged();
              })
            }
          />
        </SettingsRow>
      </SettingsGroup>
    </>
  );
}

/** What protected this request, claiming no more than the receipt says. */
function PrivacyPill({ receipt }: { receipt: NBRouterUsageReceipt }) {
  const [text, tone] = receipt.attested
    ? ["Verified hardware", "bg-[var(--success)]/12 text-[var(--success)]"]
    : receipt.privacyTier === "zdr"
      ? ["Not stored", "bg-[var(--accent-soft)] text-[var(--accent)]"]
      : ["Standard", "bg-[var(--surface-active)] text-[var(--fg-muted)]"];
  return <span className={`shrink-0 rounded-full px-2 py-0.5 text-[10.5px] font-medium ${tone}`}>{text}</span>;
}

function ReceiptsTab({ bridge }: { bridge: NBRouterWalletBridge }) {
  const [receipts, setReceipts] = useState<NBRouterUsageReceipt[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(async () => {
    try {
      setReceipts(await bridge.listReceipts());
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  }, [bridge]);
  useEffect(() => void load(), [load]);
  return (
    <SettingsGroup hint="Receipts never include what you wrote or what the model replied.">
      {error && (
        <div role="alert" className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-[12px] text-[var(--danger)]">
          <span>{error}</span>
          <ActionButton onClick={() => void load()}>Try again</ActionButton>
        </div>
      )}
      {!receipts && !error && <Loading>Loading receipts…</Loading>}
      {receipts?.length === 0 && <p className="px-3.5 py-3 text-[12px] text-[var(--fg-subtle)]">No receipts yet.</p>}
      {receipts?.map((receipt) => (
        <div key={receipt.id} data-receipt-row="true" className="flex min-h-11 items-center justify-between gap-4 px-3.5 py-2">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span className="min-w-0 text-[12.5px] break-words text-[var(--fg)]">{receipt.model}</span>
              <PrivacyPill receipt={receipt} />
            </div>
            <div className="mt-0.5 text-[11px] tabular-nums text-[var(--fg-subtle)]">{formatDate(receipt.createdAt)}</div>
          </div>
          <div className="shrink-0 text-right tabular-nums">
            <div className="text-[12.5px] text-[var(--fg)]">{formatUsd(receipt.totalCostUsd)}</div>
            <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">{(receipt.promptTokens + receipt.completionTokens).toLocaleString()} tokens</div>
          </div>
        </div>
      ))}
    </SettingsGroup>
  );
}

/** A remove button that asks once more before it acts. */
export function ConfirmButton({ label, name, busy, disabled, onConfirm }: { label: string; name: string; busy: boolean; disabled: boolean; onConfirm: () => void }) {
  const [asking, setAsking] = useState(false);
  if (!asking) return <ActionButton aria-label={`${label} ${name}`} disabled={disabled} onClick={() => setAsking(true)}>{label}</ActionButton>;
  return (
    <>
      <ActionButton tone="danger" aria-label={`Confirm: ${label.toLowerCase()} ${name}`} busy={busy} disabled={disabled} onClick={onConfirm}>{label}?</ActionButton>
      <ActionButton disabled={disabled} onClick={() => setAsking(false)}>Cancel</ActionButton>
    </>
  );
}
