/**
 * Website flow after signing in with NorfBay (`code.norfbay.ai`):
 *   - exchanges the OIDC callback code (after it has already been removed from the address bar),
 *   - shows the person's online computers live (opening directly when only one is online),
 *   - runs first-time six-digit confirmation (requiring both sides before sending anything),
 *   - refuses computers whose pinned key changed with an explicit Forget option,
 *   - mounts the full NB Code app over the encrypted link with automatic background reconnect.
 */
import { AlertTriangle, Laptop, ShieldCheck, X } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { errorText } from "../api";
import { NorfBayMonogram } from "../components/NBCodeLogo";
import { ActionButton, Loading, Notice } from "../components/NBRouterWalletModal";
import { SettingsGroup, SettingsRow } from "../components/SettingsRows";
import { TailscaleConnectModal } from "../components/TailscaleConnectModal";
import type { LinkOnlineHost } from "../web/contracts";
import { describeThisBrowser } from "./accountApi";
import {
  beginSignIn,
  clearLinkSession,
  completeSignIn,
  signOutHere,
  type LinkAuthSession,
  type PendingAuthCallback,
} from "./auth";
import { formatVerificationCode } from "./crypto";
import { LinkGuestClient, type LinkConnectionState } from "./relay";

const ACTIVE_HOST_KEY = "nb-link:active-host";
const PICK_HOST_KEY = "nb-link:pick-host";

function readTabHostId(): string | null {
  try {
    return window.sessionStorage.getItem(ACTIVE_HOST_KEY);
  } catch {
    return null;
  }
}

function saveTabHostId(id: string | null): void {
  try {
    if (id) window.sessionStorage.setItem(ACTIVE_HOST_KEY, id);
    else window.sessionStorage.removeItem(ACTIVE_HOST_KEY);
  } catch {
    // Ignore restricted storage.
  }
}

function consumePickHostFlag(): boolean {
  try {
    const picking = window.sessionStorage.getItem(PICK_HOST_KEY) === "1";
    window.sessionStorage.removeItem(PICK_HOST_KEY);
    return picking;
  } catch {
    return false;
  }
}

function setPickHostFlag(): void {
  try {
    window.sessionStorage.setItem(PICK_HOST_KEY, "1");
  } catch {
    // Ignore restricted storage.
  }
}

export interface LinkGateProps {
  initialSession: LinkAuthSession | null;
  authCallback: PendingAuthCallback | null;
  onSignedOut: (notice?: string) => void;
  /** Optional wallet controls rendered in the connected top bar, matching Tailscale pairing. */
  renderWalletControls?: (hostName: string) => ReactNode;
  children: ReactNode;
}

export function LinkGate({
  initialSession,
  authCallback,
  onSignedOut,
  renderWalletControls,
  children,
}: LinkGateProps) {
  const [session, setSession] = useState<LinkAuthSession | null>(initialSession);
  const [completing, setCompleting] = useState(Boolean(authCallback && !initialSession));
  const callbackRan = useRef(false);

  useEffect(() => {
    if (!authCallback || session || callbackRan.current) return;
    callbackRan.current = true;
    let active = true;
    void completeSignIn(authCallback).then(
      (next) => {
        if (!active) return;
        setSession(next);
        setCompleting(false);
      },
      (error) => {
        if (!active) return;
        setCompleting(false);
        onSignedOut(errorText(error));
      },
    );
    return () => {
      active = false;
    };
  }, [authCallback, session, onSignedOut]);

  if (completing || !session) {
    return (
      <LinkFrame>
        <div data-link-signing-in="true" className="mx-auto flex w-full max-w-md flex-col items-center gap-3 text-center">
          <Loading>Signing in with NorfBay…</Loading>
        </div>
      </LinkFrame>
    );
  }

  return (
    <SignedInLink
      session={session}
      onSignedOut={onSignedOut}
      renderWalletControls={renderWalletControls}
    >
      {children}
    </SignedInLink>
  );
}

function SignedInLink({
  session,
  onSignedOut,
  renderWalletControls,
  children,
}: {
  session: LinkAuthSession;
  onSignedOut: (notice?: string) => void;
  renderWalletControls?: (hostName: string) => ReactNode;
  children: ReactNode;
}) {
  const [state, setState] = useState<LinkConnectionState>({ phase: "connecting_relay", hosts: [] });
  const [barShown, setBarShown] = useState(true);
  const [showTailscale, setShowTailscale] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  const clientRef = useRef<LinkGuestClient | null>(null);
  const mountedAppRef = useRef(false);
  const phaseRef = useRef<LinkConnectionState["phase"]>("connecting_relay");
  /** Why the app that is open has lost its sign-in. It stays, with what is being written in it. */
  const [expired, setExpired] = useState<string | null>(null);
  const onSignedOutRef = useRef(onSignedOut);
  onSignedOutRef.current = onSignedOut;

  useEffect(() => {
    const picking = consumePickHostFlag();
    const rememberedHostId = picking ? null : readTabHostId();
    const client = new LinkGuestClient({
      session,
      deviceName: describeThisBrowser(),
      initialHostId: rememberedHostId,
      autoOpenSingleHost: !picking,
      onState: (next) => {
        if (next.phase === "token_expired") {
          clearLinkSession();
          if (phaseRef.current === "connected") {
            setExpired(next.reason);
            setBarShown(true);
          } else if (mountedAppRef.current) {
            // Nothing of the app is on the screen, and its memory shouldn't outlive the sign-in.
            window.location.reload();
          } else {
            onSignedOutRef.current(next.reason);
          }
          return;
        }
        if (next.phase === "other_computer") {
          saveTabHostId(next.host.id);
          window.location.reload();
          return;
        }
        phaseRef.current = next.phase;
        if (next.phase === "connected") {
          mountedAppRef.current = true;
          saveTabHostId(next.host.id);
        }
        setState(next);
      },
    });
    clientRef.current = client;
    client.start();
    return () => {
      client.dispose();
      clientRef.current = null;
    };
  }, [session]);

  const signInAgain = () => {
    setExpired("Opening NorfBay sign-in…");
    beginSignIn().catch((error) => setExpired(errorText(error)));
  };

  const signOut = () => {
    signOutHere();
    saveTabHostId(null);
    clientRef.current?.dispose();
    if (mountedAppRef.current) {
      window.location.reload();
      return;
    }
    onSignedOut();
  };

  const switchComputer = () => {
    saveTabHostId(null);
    if (mountedAppRef.current) {
      // Reloading drops the previous computer's in-memory project and thread state while keeping the tab signed in.
      setPickHostFlag();
      clientRef.current?.dispose();
      window.location.reload();
      return;
    }
    clientRef.current?.backToHosts();
  };

  const accountLabel = session.name || session.email || null;

  if (state.phase === "connected") {
    const { host, notice } = state;
    const status = expired ? "signed_out" : state.status;
    const dotTone = status === "online" ? "bg-[var(--success)]" : "bg-[var(--warning)]";
    return (
      <div className="flex h-full flex-col bg-[var(--bg)]">
        {barShown && (
          <div
            data-machine-bar={status}
            data-link-bar="true"
            role={status === "online" ? "status" : "alert"}
            className="flex min-h-11 shrink-0 items-center gap-1 border-b border-[var(--border)] bg-[var(--sidebar)] pl-4 text-[12px] text-[var(--fg-muted)]"
          >
            <span aria-hidden="true" className={`mr-1.5 h-1.5 w-1.5 shrink-0 rounded-full ${dotTone}`} />
            <span className={`min-w-0 flex-1 ${expired ? "py-2" : "truncate"}`}>
              {expired ? (
                expired
              ) : status === "online" ? (
                <>
                  <span className="max-sm:hidden">Connected to </span>
                  {host.name}
                </>
              ) : status === "offline" ? (
                `${host.name} is offline. Waiting for it to come back…`
              ) : (
                notice ?? `Reconnecting to ${host.name}…`
              )}
            </span>
            {status === "online" && renderWalletControls?.(host.name)}
            {expired ? (
              <LinkBarButton name="sign-in-again" onClick={signInAgain}>Sign in again</LinkBarButton>
            ) : (
              <LinkBarButton onClick={switchComputer}>Switch</LinkBarButton>
            )}
            {!expired && <LinkBarButton onClick={signOut}>Sign out</LinkBarButton>}
            <LinkBarButton label="Hide this bar" onClick={() => setBarShown(false)}>
              <X className="h-3.5 w-3.5" />
            </LinkBarButton>
          </div>
        )}
        <div className="min-h-0 flex-1">{children}</div>
      </div>
    );
  }

  return (
    <LinkFrame
      headerRight={
        <div className="flex items-center gap-2">
          {accountLabel && (
            <span className="max-w-44 truncate text-[12px] text-[var(--fg-muted)] max-sm:hidden">
              {accountLabel}
            </span>
          )}
          <ActionButton data-link-sign-out="true" onClick={signOut}>
            Sign out
          </ActionButton>
        </div>
      }
    >
      {state.phase === "connecting_relay" && (
        <div data-link-connecting-relay="true" className="mx-auto flex w-full max-w-md flex-col items-center gap-3 text-center">
          <Loading>Finding your online computers…</Loading>
        </div>
      )}

      {state.phase === "connecting_host" && (
        <div data-link-connecting-host="true" className="mx-auto flex w-full max-w-md flex-col items-center gap-4 text-center">
          <Loading>Connecting to {state.host.name}…</Loading>
          <ActionButton onClick={() => clientRef.current?.backToHosts()}>Cancel</ActionButton>
        </div>
      )}

      {state.phase === "hosts" && (
        <div data-link-hosts="true" className="mx-auto w-full max-w-lg space-y-4">
          {state.error && <Notice tone="danger">{state.error}</Notice>}
          {state.hosts.length === 0 ? (
            <section
              data-link-no-hosts="true"
              className="space-y-4 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5"
            >
              <div className="flex items-center gap-2.5">
                <Laptop aria-hidden="true" className="h-5 w-5 shrink-0 text-[var(--fg-muted)]" />
                <h2 className="text-[17px] font-semibold tracking-[-0.02em] text-[var(--fg)]">No computers online</h2>
              </div>
              <p className="text-[13px] leading-relaxed text-[var(--fg-muted)]">
                On your computer, open NB Code, go to <span className="font-medium text-[var(--fg)]">Settings → Phone and tablet</span>, sign in with the same NorfBay account, and turn on NorfBay link.
              </p>
              <p className="text-[12px] leading-relaxed text-[var(--fg-subtle)]">
                This page updates automatically as soon as your computer comes online. Encrypted between your devices. The relay can't read it.
              </p>
              <div className="flex flex-wrap items-center gap-2 pt-1">
                <ActionButton data-connect-computer="true" onClick={() => setShowTailscale(true)}>
                  Connect another way
                </ActionButton>
              </div>
            </section>
          ) : (
            <div className="space-y-4">
              <div className="space-y-1 px-1">
                <h2 className="text-[19px] font-semibold tracking-[-0.02em] text-[var(--fg)]">Your online computers</h2>
                <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
                  Choose a computer to open. Encrypted between your devices. The relay can't read it.
                </p>
              </div>
              <SettingsGroup>
                {state.hosts.map((host) => (
                  <HostRow key={host.id} host={host} onConnect={(selected) => clientRef.current?.selectHost(selected)} />
                ))}
              </SettingsGroup>
              <div className="flex flex-wrap items-center justify-between gap-2 px-1">
                <ActionButton data-connect-computer="true" onClick={() => setShowTailscale(true)}>
                  Connect another way
                </ActionButton>
              </div>
            </div>
          )}
        </div>
      )}

      {state.phase === "verify" && (
        <section
          data-link-verify="true"
          className="mx-auto w-full max-w-md space-y-5 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 text-center sm:p-6"
        >
          <div className="mx-auto flex h-10 w-10 items-center justify-center rounded-full bg-[var(--accent-soft)] text-[var(--accent)]">
            <ShieldCheck aria-hidden="true" className="h-5 w-5" />
          </div>
          <div className="space-y-1.5">
            <h2 className="text-[18px] font-semibold tracking-[-0.02em] text-[var(--fg)]">
              Check this number on {state.host.name}
            </h2>
            <p className="text-[13px] leading-relaxed text-[var(--fg-muted)]">
              Allow it on {state.host.name}, if it shows the same number
            </p>
          </div>
          <div
            data-link-code="true"
            aria-label={`Verification code ${state.code.split("").join(" ")}`}
            className="rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-4 py-4 font-mono text-[34px] font-semibold tracking-[0.2em] tabular-nums text-[var(--fg)] select-all sm:text-[40px]"
          >
            {formatVerificationCode(state.code)}
          </div>
          <p role="status" className="text-[12px] leading-relaxed text-[var(--fg-subtle)]">
            {state.guestConfirmed && !state.hostAllowed
              ? `Waiting for you to click Allow on ${state.host.name}…`
              : state.hostAllowed && !state.guestConfirmed
                ? `${state.host.name} allowed this browser. Confirm that the numbers match to continue.`
                : "Both devices must confirm before anything is sent. Encrypted between your devices. The relay can't read it."}
          </p>
          <div className="flex flex-wrap justify-center gap-2 pt-1">
            <ActionButton onClick={() => clientRef.current?.backToHosts()}>Cancel</ActionButton>
            <ActionButton
              data-numbers-match="true"
              tone="primary"
              busy={state.guestConfirmed && !state.hostAllowed}
              disabled={state.guestConfirmed}
              onClick={() => clientRef.current?.confirmNumbersMatch()}
            >
              The numbers match
            </ActionButton>
          </div>
        </section>
      )}

      {state.phase === "key_changed" && (
        <section
          data-link-key-changed="true"
          role="alert"
          className="mx-auto w-full max-w-md space-y-4 rounded-2xl border border-[var(--danger)]/40 bg-[var(--surface)] p-5 sm:p-6"
        >
          <div className="flex items-center gap-2.5 text-[var(--danger)]">
            <AlertTriangle aria-hidden="true" className="h-5 w-5 shrink-0" />
            <h2 className="text-[17px] font-semibold tracking-[-0.02em] text-[var(--fg)]">
              {state.host.name}’s key changed
            </h2>
          </div>
          <p className="text-[13px] leading-relaxed text-[var(--fg-muted)]">
            This browser remembers a different key for <span className="font-medium text-[var(--fg)]">{state.host.name}</span>, so NB Code didn't open it.
            This happens if NB Code was reinstalled or reset there, or if something else is pretending to be your computer.
          </p>
          <p className="text-[12px] leading-relaxed text-[var(--fg-subtle)]">
            If you expect this change, forget the saved key to verify six new digits on both devices.
          </p>
          <div className="flex flex-wrap justify-end gap-2 pt-1">
            <ActionButton onClick={() => clientRef.current?.backToHosts()}>Back</ActionButton>
            <ActionButton
              data-link-forget="true"
              tone="danger"
              busy={forgetting}
              onClick={() => {
                setForgetting(true);
                void clientRef.current?.forgetAndReconnect(state.host).finally(() => setForgetting(false));
              }}
            >
              Forget {state.host.name}
            </ActionButton>
          </div>
        </section>
      )}

      {state.phase === "refused" && (
        <section
          data-link-refused="true"
          role="alert"
          className="mx-auto w-full max-w-md space-y-4 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 sm:p-6"
        >
          <h2 className="text-[17px] font-semibold tracking-[-0.02em] text-[var(--fg)]">
            Couldn't open {state.host.name}
          </h2>
          <p className="text-[13px] leading-relaxed text-[var(--fg-muted)]">{state.reason}</p>
          <div className="flex flex-wrap justify-end gap-2 pt-1">
            <ActionButton onClick={() => clientRef.current?.backToHosts()}>Back to computers</ActionButton>
            <ActionButton tone="primary" onClick={() => clientRef.current?.selectHost(state.host)}>
              Try again
            </ActionButton>
          </div>
        </section>
      )}

      {showTailscale && <TailscaleConnectModal onClose={() => setShowTailscale(false)} />}
    </LinkFrame>
  );
}

function HostRow({ host, onConnect }: { host: LinkOnlineHost; onConnect: (host: LinkOnlineHost) => void }) {
  return (
    <div data-link-host={host.id}>
      <SettingsRow
        label={<span className="font-medium text-[var(--fg)]">{host.name}</span>}
        hint={
          <span className="inline-flex items-center gap-1.5 text-[var(--success)]">
            <span aria-hidden="true" className="h-1.5 w-1.5 rounded-full bg-[var(--success)]" />
            Online
          </span>
        }
      >
        <ActionButton tone="primary" aria-label={`Connect ${host.name}`} onClick={() => onConnect(host)}>
          Connect
        </ActionButton>
      </SettingsRow>
    </div>
  );
}

function LinkFrame({ headerRight, children }: { headerRight?: ReactNode; children: ReactNode }) {
  return (
    <div data-link-shell="true" data-app-shell="true" className="flex h-full flex-col bg-[var(--bg)] text-[var(--fg)]">
      <header className="flex min-h-14 shrink-0 items-center gap-2 border-b border-[var(--border)] px-3 py-1.5 sm:px-4">
        <NorfBayMonogram className="h-4 w-6 shrink-0" />
        <h1 className="min-w-0 flex-1 truncate text-[13.5px] font-semibold tracking-[-0.02em]">NB Code</h1>
        {headerRight}
      </header>
      <main className="min-h-0 flex-1 overflow-y-auto">
        <div className="flex min-h-full items-center justify-center px-4 py-8 sm:px-6">{children}</div>
      </main>
    </div>
  );
}

function LinkBarButton({ label, name, onClick, children }: { label?: string; name?: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      data-link-bar-button={name}
      aria-label={label}
      onClick={onClick}
      className="flex min-h-11 min-w-11 shrink-0 items-center justify-center px-2.5 font-medium text-[var(--fg-muted)] transition hover:text-[var(--fg)]"
    >
      {children}
    </button>
  );
}
