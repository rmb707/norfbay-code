/**
 * "NorfBay account" section inside Settings -> Phone and tablet.
 * Talks to `/api/account*` and refreshes whenever the daemon broadcasts `account_changed`.
 */
import { useCallback, useEffect, useState } from "react";
import { errorText } from "../api";
import { ConfirmButton, PRIMARY, QUIET, SECONDARY, SettingsGroup, SettingsRow } from "../components/SettingsRows";
import { Switch } from "../components/Switch";
import type { NorfBayAccountState } from "../web/contracts";
import {
  ACCOUNT_CHANGED,
  accountApi,
  accountChanged,
  isLocalComputer,
  isUnsupportedAccountError,
  openAccountSignIn,
} from "./accountApi";
import { formatVerificationCode } from "./crypto";

const SIGN_IN_POLL_MS = 2_000;
const SIGN_IN_POLL_LIMIT_MS = 120_000;

function formatTime(iso: string): string {
  const date = new Date(iso);
  return Number.isNaN(date.getTime())
    ? iso
    : date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

function linkStatusText(link: NorfBayAccountState["link"]): { label: string; dot: string; hint: string } {
  switch (link.state) {
    case "online":
      return {
        label: "Online",
        dot: "bg-[var(--success)]",
        hint: "Open code.norfbay.ai on your phone or another browser.",
      };
    case "connecting":
      return {
        label: "Connecting…",
        dot: "bg-[var(--warning)]",
        hint: "Connecting to the NorfBay relay…",
      };
    case "problem":
      return {
        label: "Problem",
        dot: "bg-[var(--danger)]",
        hint: link.problem || "Couldn't reach the relay. NB Code will keep trying.",
      };
    default:
      return {
        label: "Off",
        dot: "bg-[var(--fg-subtle)]",
        hint: "Turn on to reach this computer from code.norfbay.ai.",
      };
  }
}

export function NorfBayAccount({ onError }: { onError: (message: string) => void }) {
  const [account, setAccount] = useState<NorfBayAccountState | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [waitingForSignIn, setWaitingForSignIn] = useState(false);
  const local = isLocalComputer();

  const load = useCallback(async () => {
    try {
      const next = await accountApi.get();
      setAccount(next);
      setUnsupported(false);
      if (next.signed_in) setWaitingForSignIn(false);
    } catch (error) {
      if (isUnsupportedAccountError(error)) {
        setUnsupported(true);
        return;
      }
      onError(errorText(error));
    }
  }, [onError]);

  useEffect(() => {
    void load();
    const refresh = () => void load();
    window.addEventListener(ACCOUNT_CHANGED, refresh);
    window.addEventListener("nb-daemon-reconnected", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      window.removeEventListener(ACCOUNT_CHANGED, refresh);
      window.removeEventListener("nb-daemon-reconnected", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [load]);

  // Poll briefly while a browser tab completes sign-in, in case focus doesn't fire immediately.
  useEffect(() => {
    if (!waitingForSignIn) return;
    const started = Date.now();
    const timer = window.setInterval(() => {
      if (Date.now() - started > SIGN_IN_POLL_LIMIT_MS) {
        setWaitingForSignIn(false);
        return;
      }
      void load();
    }, SIGN_IN_POLL_MS);
    return () => window.clearInterval(timer);
  }, [waitingForSignIn, load]);

  if (unsupported) return null;

  const act = async (key: string, work: () => Promise<unknown>) => {
    setBusyKey(key);
    onError("");
    try {
      await work();
      await load();
      accountChanged();
    } catch (error) {
      onError(errorText(error));
    } finally {
      setBusyKey(null);
    }
  };

  const signIn = async () => {
    setBusyKey("sign-in");
    onError("");
    try {
      await openAccountSignIn();
      setWaitingForSignIn(true);
    } catch (error) {
      onError(errorText(error));
    } finally {
      setBusyKey(null);
    }
  };

  const description =
    "Optional. Reach NB Code from your phone without Tailscale. Encrypted between your devices. The relay can't read it.";

  if (!account || (!account.offered && !account.signed_in)) return null;

  const status = linkStatusText(account.link);

  return (
    <div data-norfbay-account={account.signed_in ? "signed-in" : "signed-out"} className="space-y-4">
      <SettingsGroup title="NorfBay account" hint={description}>
        {!account.signed_in ? (
          <SettingsRow
            label="Sign in with NorfBay"
            hint={
              waitingForSignIn
                ? "Finish signing in in your browser…"
                : local
                  ? "Optional — NB Code works here and over Tailscale without an account."
                  : "Sign in on this computer to turn on NorfBay link."
            }
          >
            {local && (
              <button
                type="button"
                data-account-sign-in="true"
                disabled={busyKey !== null}
                onClick={() => void signIn()}
                className={`${PRIMARY} text-xs touch:min-h-11`}
              >
                {busyKey === "sign-in" ? "Opening…" : "Sign in"}
              </button>
            )}
          </SettingsRow>
        ) : (
          <>
            <SettingsRow
              label={account.name || account.email || "Signed in"}
              hint={account.name && account.email ? account.email : "NorfBay account"}
            >
              {local && (
                <ConfirmButton
                  label="Sign out"
                  question="Signs out, ends every connection and forgets all allowed devices."
                  confirm="Sign out"
                  disabled={busyKey !== null}
                  onConfirm={() => void act("sign-out", () => accountApi.signOut())}
                  className={`${SECONDARY} touch:min-h-11`}
                >
                  Sign out
                </ConfirmButton>
              )}
            </SettingsRow>

            <SettingsRow
              label={
                <span className="inline-flex flex-wrap items-center gap-2">
                  <span>NorfBay link</span>
                  <span
                    data-account-link-state={account.link.state}
                    className="inline-flex items-center gap-1.5 rounded-full bg-[var(--surface-active)] px-2 py-0.5 text-[11px] font-medium text-[var(--fg-muted)]"
                  >
                    <span aria-hidden="true" className={`h-1.5 w-1.5 rounded-full ${status.dot}`} />
                    {status.label}
                  </span>
                </span>
              }
              hint={
                <span className={account.link.state === "problem" ? "text-[var(--danger)]" : undefined}>
                  {status.hint}
                </span>
              }
            >
              <Switch
                label="NorfBay link"
                value={account.link.on}
                disabled={busyKey !== null || !local}
                onChange={(on) => void act("link", () => accountApi.setLink(on))}
              />
            </SettingsRow>
          </>
        )}
      </SettingsGroup>

      {account.signed_in && account.waiting.length > 0 && (
        <SettingsGroup title="Waiting to connect">
          {account.waiting.map((device) => (
            <div key={device.id} data-account-waiting={device.id} className="space-y-3 px-3.5 py-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <div className="text-[12.5px] font-medium text-[var(--fg)]">
                    Allow {device.name}? It must show this number:
                  </div>
                  <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">
                    Asked {formatTime(device.asked_at)}
                  </div>
                </div>
                <div
                  data-account-waiting-code={device.id}
                  aria-label={`Code ${device.code.split("").join(" ")}`}
                  className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-1.5 font-mono text-[24px] font-semibold tracking-[0.18em] tabular-nums text-[var(--fg)]"
                >
                  {formatVerificationCode(device.code)}
                </div>
              </div>
              {local ? (
                <div className="flex flex-wrap justify-end gap-2">
                  <button
                    type="button"
                    data-account-refuse={device.id}
                    disabled={busyKey !== null}
                    onClick={() => void act(`refuse:${device.id}`, () => accountApi.removeDevice(device.id))}
                    className={`${SECONDARY} touch:min-h-11`}
                  >
                    Refuse
                  </button>
                  <button
                    type="button"
                    data-account-allow={device.id}
                    disabled={busyKey !== null}
                    onClick={() => void act(`allow:${device.id}`, () => accountApi.allowDevice(device.id, device.code))}
                    className={`${PRIMARY} text-xs touch:min-h-11`}
                  >
                    Allow
                  </button>
                </div>
              ) : (
                <p className="text-[11px] text-[var(--fg-subtle)]">
                  Only someone at this computer can allow or refuse a device.
                </p>
              )}
            </div>
          ))}
        </SettingsGroup>
      )}

      {account.signed_in && (
        <SettingsGroup
          title="Allowed devices"
          hint={!local ? "Changes to your account and allowed devices can only be made on this computer." : undefined}
        >
          {account.devices.length === 0 ? (
            <p className="px-3.5 py-3 text-[11.5px] text-[var(--fg-muted)]">
              No devices allowed yet. Open code.norfbay.ai on your phone and sign in to connect it.
            </p>
          ) : (
            account.devices.map((device) => (
              <div key={device.id} data-account-device={device.id} className="flex flex-wrap items-center gap-3 px-3.5 py-2.5">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="truncate text-[12.5px] font-medium text-[var(--fg)]">{device.name}</span>
                    {device.online && (
                      <span className="rounded-full bg-[var(--success)]/12 px-2 py-0.5 text-[10.5px] font-medium text-[var(--success)]">
                        Online
                      </span>
                    )}
                  </div>
                  <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">
                    {device.last_seen ? `Last seen ${formatTime(device.last_seen)}` : `Allowed ${formatTime(device.allowed_at)}`}
                  </div>
                </div>
                {local && (
                  <ConfirmButton
                    label={`Remove ${device.name}`}
                    question="Cut it off?"
                    confirm="Remove"
                    disabled={busyKey !== null}
                    onConfirm={() => void act(`remove:${device.id}`, () => accountApi.removeDevice(device.id))}
                    className={`${QUIET} touch:min-h-11`}
                  >
                    Remove
                  </ConfirmButton>
                )}
              </div>
            ))
          )}
        </SettingsGroup>
      )}
    </div>
  );
}
