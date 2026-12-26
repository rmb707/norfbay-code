import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ApiError, errorText } from "../api";
import { WALLET_CHANGED, createDaemonWalletBridge, isHostedWebOrigin } from "../daemonTransport";
import { untouchedSince } from "../untouched";
import type { CreatedPairToken, DaemonWebAccessState, NBRouterStatus } from "../web/contracts";
import { showsRouter } from "../web/nbrouterClient";
import { createSharedWalletBridge } from "../web/sharedWallet";
import { ActionButton, ActionLink, ConfirmButton, CopyButton, CopyLine, Loading, NBRouterWalletModal, Notice, TextField, formatDate, formatUsd, useAction } from "./NBRouterWalletModal";
import { SettingsGroup, SettingsRow } from "./SettingsRows";
import { Switch } from "./Switch";

function LoadFailed({ error, onRetry }: { error: string; onRetry: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-[12px] text-[var(--fg-muted)]">
      <span>{error}</span>
      <ActionButton onClick={onRetry}>Try again</ActionButton>
    </div>
  );
}

const bridge = isHostedWebOrigin() ? createSharedWalletBridge() : createDaemonWalletBridge();

/** Optional: NB Code works without the router. */
export function PrivateRouter() {
  const [status, setStatus] = useState<NBRouterStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [walletOpen, setWalletOpen] = useState(false);
  const load = useCallback(async () => {
    try {
      setStatus(await bridge.getStatus());
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  }, []);
  useEffect(() => void load(), [load]);

  if (!showsRouter(!!status?.configured)) return null;
  return (
    <div data-nbrouter-settings="true" className="pt-3">
      <SettingsGroup
        title="Private router"
        hint="Optional. A prepaid way to use private models without a name or email. NB Code works without it, and your other providers don't change."
      >
        {error && <LoadFailed error={error} onRetry={() => void load()} />}
        {!status && !error && <Loading>Checking the router…</Loading>}
        {status && (
          <>
            <SettingsRow label="Status" hint={<span className="font-mono break-all">{status.routerUrl}</span>}>
              <span data-router-status="true" className="text-[12px] text-[var(--fg-muted)]">{status.configured ? "Connected" : "Not set up"}</span>
            </SettingsRow>
            {status.configured && (
              <SettingsRow label="Balance">
                <span data-router-balance="true" className="text-[12.5px] tabular-nums text-[var(--fg)]">
                  {status.balance ? formatUsd(status.balance.balanceUsd) : "Not available right now"}
                </span>
              </SettingsRow>
            )}
            <SettingsRow label="Wallet" hint="Your private key, balance and receipts.">
              <ActionButton data-open-wallet="true" onClick={() => setWalletOpen(true)}>{status.configured ? "Open wallet" : "Set up"}</ActionButton>
            </SettingsRow>
          </>
        )}
      </SettingsGroup>
      {createPortal(
        <NBRouterWalletModal
          open={walletOpen}
          bridge={bridge}
          onClose={() => {
            setWalletOpen(false);
            void load();
            window.dispatchEvent(new Event(WALLET_CHANGED));
          }}
        />,
        document.body,
      )}
    </div>
  );
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(`/api/tailscale/${path}`, {
    method,
    headers: body === undefined ? undefined : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await res.text();
  let answer: unknown = null;
  try {
    answer = text ? JSON.parse(text) : null;
  } catch {
    // Not JSON: the status decides below.
  }
  if (!res.ok) {
    const said = (answer as { error?: unknown } | null)?.error;
    const message = typeof said === "string" && said ? said : `HTTP ${res.status}`;
    throw new ApiError(message, res.status, res.status === 405 || (res.status === 404 && message === "API route not found"));
  }
  return answer as T;
}

export function RemoteAccess({ onConnectComputer }: { onConnectComputer: () => void }) {
  const [access, setAccess] = useState<DaemonWebAccessState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [name, setName] = useState("");
  const [created, setCreated] = useState<CreatedPairToken | null>(null);
  const { busy, run, notice } = useAction();
  const load = useCallback(async () => {
    try {
      setAccess(await request<DaemonWebAccessState>("GET", "web-access"));
      setError(null);
    } catch (e) {
      setError(errorText(e));
    }
  }, []);
  useEffect(() => void load(), [load]);

  const setPairing = (enabled: boolean) =>
    run("pairing", async () => {
      await request("PUT", "web-access", { enabled });
      setConfirming(false);
      setCreated(null);
      await load();
    });
  const asked = useRef(0);
  const showCreated = useCallback((element: HTMLElement | null) => {
    if (untouchedSince(asked.current)) element?.scrollIntoView({ block: "nearest" });
  }, []);
  const pair = () => {
    asked.current = performance.now();
    return run("pair", async () => {
      const made = await request<CreatedPairToken>("POST", "pair-tokens", { label: name.trim() });
      setName("");
      // The list above the link grows by a row, which would push the link off the screen again.
      await load();
      setCreated(made);
    });
  };
  const site = access ? new URL(access.allowedOrigin).host : "";

  return (
    <div data-remote-access="true" className="space-y-2">
      <SettingsGroup title="Remote browser access" hint="Only devices signed in to Tailscale as you can open this address.">
        <SettingsRow label="Open another computer" hint="Find NB Code on your other computers.">
          <ActionButton data-connect-computer="true" onClick={onConnectComputer}>Connect a computer</ActionButton>
        </SettingsRow>
        {error && <LoadFailed error={error} onRetry={() => void load()} />}
        {!access && !error && <Loading>Checking remote access…</Loading>}
        {access && (
          <>
            <SettingsRow
              label="Use NB Code from your other devices"
              hint={access.tailscaleServeActive && access.tailscaleUrl ? <span className="font-mono break-all">{access.tailscaleUrl}</span> : "Gives this computer a secure address on your Tailscale network."}
            >
              {access.tailscaleServeActive && access.tailscaleUrl ? (
                <>
                  <CopyButton text={access.tailscaleUrl} />
                  <ActionLink href={access.tailscaleUrl}>Open</ActionLink>
                </>
              ) : (
                <ActionButton
                  tone="primary"
                  data-enable-serve="true"
                  busy={busy === "serve"}
                  disabled={!!busy}
                  onClick={() =>
                    void run("serve", async () => {
                      await request("POST", "serve/enable");
                      await load();
                    })
                  }
                >
                  Turn on
                </ActionButton>
              )}
            </SettingsRow>
            <SettingsRow label={`Let ${site} control this computer`} hint="Off unless you turn it on. Turning it off ends every pairing. You don't need it to use the address above.">
              <Switch
                label={`Let ${site} control this computer`}
                value={access.enabled}
                disabled={!!busy}
                onChange={(on) => (on ? setConfirming(true) : void setPairing(false))}
              />
            </SettingsRow>
            {confirming && !access.enabled && (
              <div data-confirm-pairing="true" className="space-y-3 px-3.5 py-3">
                <Notice tone="warning">
                  A paired website can read your files and run commands on this computer. So can anyone who is able to change the code on {site}. Turn this on only if you trust whoever runs it.
                </Notice>
                <div className="flex flex-wrap gap-2">
                  <ActionButton tone="danger" data-confirm-pairing-on="true" busy={busy === "pairing"} disabled={!!busy} onClick={() => void setPairing(true)}>Turn on pairing</ActionButton>
                  <ActionButton disabled={!!busy} onClick={() => setConfirming(false)}>Cancel</ActionButton>
                </div>
              </div>
            )}
            {access.enabled && (
              <>
                <p data-pairing-warning="true" className="px-3.5 py-2.5 text-[11.5px] leading-relaxed text-[var(--warning)]">
                  Paired browsers can run commands on this computer through {site}. Revoke any you don't recognize. That disconnects them, but doesn't stop programs they already started.
                </p>
                {access.activeTokens.map((token) => (
                  <div key={token.id} data-pairing-row={token.id}>
                    <SettingsRow
                      label={token.label}
                      hint={`${token.lastUsedAt ? `Last used ${formatDate(token.lastUsedAt)}` : "Not used yet"}. Ends ${formatDate(token.expiresAt)}.`}
                    >
                      <ConfirmButton
                        label="Revoke"
                        name={token.label}
                        busy={busy === token.id}
                        disabled={!!busy}
                        onConfirm={() =>
                          void run(token.id, async () => {
                            await request("DELETE", `pair-tokens/${encodeURIComponent(token.id)}`);
                            if (created?.id === token.id) setCreated(null);
                            await load();
                            return `${token.label} can't use this computer any more.`;
                          })
                        }
                      />
                    </SettingsRow>
                  </div>
                ))}
                <form
                  className="flex flex-wrap items-end gap-2 px-3.5 py-3"
                  onSubmit={(event) => {
                    event.preventDefault();
                    void pair();
                  }}
                >
                  <TextField label="Pair a browser" value={name} maxLength={80} placeholder="Work laptop" data-pairing-name="true" onChange={(event) => setName(event.target.value)} />
                  <ActionButton type="submit" data-create-pairing="true" busy={busy === "pair"} disabled={!name.trim() || !!busy}>Create pairing link</ActionButton>
                </form>
              </>
            )}
          </>
        )}
      </SettingsGroup>
      {access?.enabled && created && (
        <section ref={showCreated} data-new-pairing="true" className="space-y-3 rounded-xl border border-[var(--warning)]/40 bg-[var(--warning)]/10 p-3.5">
          <p className="text-[12px] leading-relaxed text-[var(--fg)]">
            {created.pairUrl ? "Open this link in the browser you want to pair." : "Turn on the Tailscale address above, then enter it with this pairing token in the browser you want to pair."} It is shown only once, and anyone who has it and can reach this computer can use it until {formatDate(created.expiresAt)}.
          </p>
          <CopyLine text={created.pairUrl ?? created.token} label={created.pairUrl ? "Copy link" : "Copy token"} />
          <ActionButton onClick={() => setCreated(null)}>Done</ActionButton>
        </section>
      )}
      {notice}
    </div>
  );
}
