import { useEffect, useState, type ReactNode } from "react";
import { Check, ExternalLink, Share, SquarePlus } from "lucide-react";
import { errorText, jsonFetch } from "../api";
import { CopyButton } from "../components/CopyButton";
import { ConfirmButton, PRIMARY, QUIET, SECONDARY, SettingsGroup, SettingsRow } from "../components/SettingsRows";
import { DeviceList } from "./Devices";
import { NorfBayAccount } from "../link/NorfBayAccount";
import { APP_NOTICES, APPLE_TOUCH, inMobileApp, isInstalled, noticeAccess, turnOn, useInstallPrompt, useThisDevice } from "./device";

interface Phone {
  step: "install_tailscale" | "start_tailscale" | "share" | "port_taken" | "ready";
  address: string | null;
  code: { size: number; path: string } | null;
  /** Who has to be signed in to Tailscale on the phone. */
  account: string | null;
  computer: string | null;
}

const LOOK_AGAIN_MS = 5000;
/** The white edge that cameras need around a code, in squares. */
const EDGE = 4;

const ON_PHONE = APPLE_TOUCH || /Android/.test(navigator.userAgent);

/** On a phone: what is left to do there. Elsewhere: how to get there. */
export function PhoneSetup(props: { onError: (message: string) => void; onOpenNotifications: () => void }) {
  const app = inMobileApp();
  return (
    <div className="space-y-6">
      {/* An app with an account to make would have to delete it, too. The account is the computer's. */}
      {!app && <NorfBayAccount onError={props.onError} />}
      {app ? <InTheApp onOpenNotifications={props.onOpenNotifications} onOpenApp={app.openSettings} /> : ON_PHONE ? <OnThePhone {...props} /> : <FromTheComputer onError={props.onError} />}
    </div>
  );
}

/** In the app there is nothing to install: what is left is what only the app knows, and its notices. */
function InTheApp({ onOpenNotifications, onOpenApp }: { onOpenNotifications: () => void; onOpenApp: () => void }) {
  return (
    <SettingsGroup title="This app">
      <SettingsRow label="Computers and app lock" hint="Switch or add a computer, and lock the app">
        <button type="button" data-app-settings="true" onClick={onOpenApp} className={SECONDARY}>Open</button>
      </SettingsRow>
      <SettingsRow label="Notifications" hint={APP_NOTICES}>
        <button type="button" onClick={onOpenNotifications} className={SECONDARY}>Choose</button>
      </SettingsRow>
    </SettingsGroup>
  );
}

function Steps({ children }: { children: ReactNode }) {
  return (
    <ol className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70">
      {children}
    </ol>
  );
}

function Step({ number, title, state, children }: { number: number; title: string; state: "done" | "now" | "later"; children?: ReactNode }) {
  return (
    <li data-phone-step={number} data-state={state} className={`flex gap-3 px-3.5 py-3 ${state === "later" ? "opacity-75" : ""}`}>
      <span
        aria-hidden
        className={`mt-px grid size-5 shrink-0 place-items-center rounded-full text-[11px] font-semibold tabular-nums ${
          state === "done" ? "bg-[var(--success)]/15 text-[var(--success)]"
          : state === "now" ? "bg-[var(--accent)] text-[var(--accent-fg)]"
          : "bg-[var(--surface-active)] text-[var(--fg-muted)]"
        }`}
      >
        {state === "done" ? <Check className="h-3 w-3" strokeWidth={2.5} /> : number}
      </span>
      <div className="min-w-0 flex-1">
        <div className="text-[12.5px] leading-[22px] font-medium text-[var(--fg)]">
          {title}
          {state === "done" && <span className="sr-only">, done</span>}
        </div>
        {children && <div className="mt-0.5 space-y-2.5 [&>:is(button,svg):first-child]:mt-2 text-[11.5px] leading-relaxed text-[var(--fg-muted)]">{children}</div>}
      </div>
    </li>
  );
}

function FromTheComputer({ onError }: { onError: (message: string) => void }) {
  const [phone, setPhone] = useState<Phone | null>(null);
  const [busy, setBusy] = useState(false);

  // Someone installs or starts Tailscale while this is open.
  useEffect(() => {
    let gone = false;
    let failed = false;
    const look = () =>
      jsonFetch<Phone>("/api/phone").then(
        (next) => {
          if (gone) return;
          setPhone(next);
          if (failed) onError("");
          failed = false;
        },
        (e) => {
          if (gone) return;
          failed = true;
          onError(errorText(e));
        },
      );
    void look();
    const timer = window.setInterval(() => !document.hidden && void look(), LOOK_AGAIN_MS);
    return () => {
      gone = true;
      window.clearInterval(timer);
    };
  }, []);

  const change = async (method: "POST" | "DELETE") => {
    setBusy(true);
    onError("");
    try {
      setPhone(await jsonFetch<Phone>("/api/phone/share", { method }));
    } catch (e) {
      onError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  if (!phone) return <p role="status" className="px-1 text-xs text-[var(--fg-muted)]">Looking at this computer…</p>;

  const { step, address, code, account } = phone;
  const hasTailscale = step !== "install_tailscale" && step !== "start_tailscale";
  return (
    <div className="space-y-4">
      <p className="px-1 text-[12px] leading-relaxed text-[var(--fg-muted)]">
        Follow your agents, answer them and get notifications on an iPhone, iPad or Android device. It talks to this computer
        directly. Only devices that you allow here get in.
      </p>
      <Steps>
        <Step number={1} title="Connect both devices with Tailscale" state={hasTailscale ? "done" : "now"}>
          {hasTailscale ? (
            <p>
              On the phone, install Tailscale too and sign in {account ? <>as <span className="font-medium [overflow-wrap:anywhere] text-[var(--fg)]">{account}</span></> : "with the same account"}.
            </p>
          ) : (
            <>
              <p>
                {step === "install_tailscale"
                  ? "Tailscale is a free app that links your own devices in a private network. Install it here and on the phone, and sign in with the same account."
                  : "Tailscale is installed here but not connected. Open it and sign in."}
              </p>
              {step === "install_tailscale" && (
                <a href="https://tailscale.com/download" target="_blank" rel="noreferrer" className={`${PRIMARY} inline-flex items-center gap-1.5 text-xs touch:min-h-11`}>
                  Get Tailscale
                  <ExternalLink aria-hidden className="h-3 w-3" />
                </a>
              )}
            </>
          )}
        </Step>
        <Step number={2} title="Give NB Code an address" state={step === "ready" ? "done" : hasTailscale ? "now" : "later"}>
          {step === "ready" && address ? (
            <>
              <p className="font-mono text-[11px] break-all text-[var(--fg)]">{address}</p>
              <div className="-mt-1 -ml-2 flex flex-wrap items-center gap-1">
                <CopyButton text={address} label="Copy" title="Copy the address" className={`${QUIET} inline-flex items-center gap-1`} />
                <ConfirmButton
                  label="Stop sharing"
                  question="Close this address?"
                  confirm="Close it"
                  disabled={busy}
                  onConfirm={() => void change("DELETE")}
                  className={QUIET}
                >
                  Stop sharing
                </ConfirmButton>
              </div>
            </>
          ) : (
            <>
              <p>
                {step === "port_taken" ? (
                  <>
                    Tailscale already uses this port for something else. Run{" "}
                    <code className="font-mono text-[11px] text-[var(--fg)]">tailscale serve status</code> in a terminal to see what, and free it.
                  </>
                ) : (
                  "It starts with https, which phones ask for, and only your own Tailscale devices that you allow here can open it."
                )}
              </p>
              {step === "share" && (
                <button type="button" data-phone-share="true" disabled={busy} onClick={() => void change("POST")} className={`${PRIMARY} text-xs`}>
                  {busy ? "Setting it up…" : "Create the address"}
                </button>
              )}
            </>
          )}
        </Step>
        <Step number={3} title="Scan this with the phone" state={step === "ready" ? "now" : "later"}>
          {code && (
            <>
              <svg
                role="img"
                aria-label="Code that opens NB Code"
                data-phone-code="true"
                viewBox={`${-EDGE} ${-EDGE} ${code.size + 2 * EDGE} ${code.size + 2 * EDGE}`}
                shapeRendering="crispEdges"
                // Cameras read dark on light, whatever the theme.
                className="block size-44 rounded-xl bg-white"
              >
                <path d={code.path} fill="#000" />
              </svg>
              <p>It lets that phone in, works once, and changes every few minutes. The page that opens says what is left: add it to the home screen, then turn on notifications.</p>
            </>
          )}
        </Step>
      </Steps>
      <DeviceList />
    </div>
  );
}

function OnThePhone({ onError, onOpenNotifications }: { onError: (message: string) => void; onOpenNotifications: () => void }) {
  const device = useThisDevice();
  const installPrompt = useInstallPrompt();
  const [busy, setBusy] = useState(false);
  const [access, setAccess] = useState(noticeAccess);
  const isSecure = window.isSecureContext;
  const installed = isInstalled();
  const isOn = device.way !== null && access === "granted";
  // Android shows notices from the browser too. Apple only from the home screen.
  const canTurnOn = isSecure && (installed || !APPLE_TOUCH);

  const start = async () => {
    setBusy(true);
    onError("");
    try {
      await turnOn();
      setAccess(noticeAccess());
    } catch (e) {
      onError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Steps>
        <Step number={1} title="Open it at its https address" state={isSecure ? "done" : "now"}>
          {!isSecure && (
            <p>
              This address starts with http. On the computer, open Settings, Phone and tablet, and scan the code you find there.
            </p>
          )}
        </Step>
        <Step number={2} title="Add it to the home screen" state={installed ? "done" : isSecure ? "now" : "later"}>
          {!installed &&
            (installPrompt ? (
              <button type="button" onClick={() => void installPrompt.prompt()} className={`${PRIMARY} text-xs`}>Install NB Code</button>
            ) : APPLE_TOUCH ? (
              <p>
                Tap <Share aria-hidden className="inline h-3.5 w-3.5 align-[-2px] text-[var(--accent)]" /> Share, then{" "}
                <SquarePlus aria-hidden className="inline h-3.5 w-3.5 align-[-2px] text-[var(--accent)]" /> Add to Home Screen. Then open NB Code
                from there.
              </p>
            ) : (
              <p>Open the browser's menu and choose Install app or Add to home screen. Then open NB Code from there.</p>
            ))}
        </Step>
        <Step number={3} title="Turn on notifications" state={isOn ? "done" : canTurnOn ? "now" : "later"}>
          {isOn ? (
            <button type="button" onClick={onOpenNotifications} className={SECONDARY}>Choose what you hear about</button>
          ) : access === "denied" ? (
            <p>They are blocked. Allow notifications for NB Code in the phone's settings.</p>
          ) : (
            <>
              <p>When an agent needs an answer or is finished, also while NB Code is closed.</p>
              {canTurnOn && (
                <button type="button" data-phone-notices="true" disabled={busy} onClick={() => void start()} className={`${installed ? PRIMARY : SECONDARY} text-xs`}>
                  {busy ? "Setting it up…" : "Turn on"}
                </button>
              )}
            </>
          )}
        </Step>
      </Steps>
    </div>
  );
}
