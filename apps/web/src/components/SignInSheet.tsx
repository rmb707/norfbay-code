import { useEffect, useRef, useState, type FormEvent } from "react";
import { AppWindow, Check, Eye, Fingerprint, KeyRound } from "lucide-react";
import { api, errorText } from "../api";
import { openBrowserWindow } from "../browser/BrowserWindow";
import type { SignInCheckpoint } from "../types";
import { ConnectLogin } from "./ConnectLogin";
import { Modal } from "./Modal";

const mainButton =
  "inline-flex items-center justify-center gap-2 rounded-lg bg-[var(--accent)] px-4 py-2 text-xs font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50";
const quietButton =
  "inline-flex items-center justify-center gap-2 rounded-lg border border-[var(--border-strong)] px-3 py-2 text-xs font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50";
const textField =
  "w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 text-[13px] text-[var(--fg)] placeholder-[var(--fg-subtle)] transition focus:border-[var(--accent)] focus:outline-none";

/** What a page needs its owner for: a yes to something saved, a password, or a window to sign in in. */
export function SignInSheet({
  checkpoint,
  onShowPage,
  onSignedIn,
  onNotify,
  onClose,
}: {
  checkpoint: SignInCheckpoint;
  onShowPage: (sessionId: string) => void;
  onSignedIn: () => Promise<void>;
  onNotify: (msg: string) => void;
  onClose: () => void;
}) {
  const { gate, session_id: sessionId } = checkpoint;
  const ask = checkpoint.ask?.wants === "by_hand" ? null : checkpoint.ask;
  const agentWaits = Boolean(checkpoint.ask);
  const site = checkpoint.ask?.site || gate.domain || "this site";
  const takesPassword = gate.kind === "login_form";
  const takesCode = gate.kind === "code";
  const [account, setAccount] = useState("");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [save, setSave] = useState(true);
  const [handsFree, setHandsFree] = useState(false);
  const [reconnect, setReconnect] = useState<string[]>([]);
  const [canSave, setCanSave] = useState(false);
  const [connecting, setConnecting] = useState(false);
  const [keychain, setKeychain] = useState(false);
  const [busy, setBusy] = useState(false);
  const [answering, setAnswering] = useState<"accept" | "decline" | "settling" | null>(null);
  const answerRound = useRef(0);
  const [cancelling, setCancelling] = useState(false);
  const waitingForPasskey = ask?.wants === "own_passkey" && answering === "accept";
  useEffect(() => {
    // Clearing the answered question during refresh must still close its sheet.
    if (checkpoint.ask?.id) {
      answerRound.current++;
      setAnswering(null);
      setCancelling(false);
    }
  }, [checkpoint.ask?.id]);
  useEffect(() => () => { answerRound.current++; }, []);
  const [error, setError] = useState("");
  const [windowId, setWindowId] = useState<string | null>(null);

  useEffect(() => {
    let closed = false;
    setReconnect([]);
    setCanSave(false);
    setKeychain(false);
    void api.signIns().then(({ can_save, site_keychain, reconnect = [] }) => {
      if (closed) return;
      setCanSave(can_save);
      setKeychain(Boolean(site_keychain));
      const url = new URL(checkpoint.url);
      if (url.protocol === "https:" && !url.username && !url.password) {
        setReconnect(reconnect.filter(one => one.kind === "password" && one.site === url.host).map(one => one.account));
      }
    }).catch(() => {});
    return () => { closed = true; };
  }, [checkpoint.url]);

  const run = async (work: () => Promise<void>, working = setBusy) => {
    working(true);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
    } finally {
      working(false);
    }
  };

  const finish = async () => {
    onNotify(`Signed in to ${site}`);
    await onSignedIn();
    onClose();
  };

  const signIn = (how: Parameters<typeof api.browserSignIn>[1]) =>
    run(async () => {
      const { observation } = await api.browserSignIn(sessionId, { ...how, url: checkpoint.url });
      if (!observation.auth_gate) return finish();
      // The next step of the site takes the place of this one.
      if (observation.auth_gate.kind !== gate.kind) return onSignedIn();
      const { why } = (observation.result ?? {}) as { why?: string };
      setError(why ? `${why}.` : `${site} still asks for a sign-in.`);
    });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (password && !busy) void signIn({ account: account.trim(), password, save: save && canSave, hands_free: save && canSave && handsFree }).then(() => setPassword(""));
  };

  // A sign-in that the owner started can ask too, so this doesn't wait for it.
  const answer = async (yes: boolean, always = false) => {
    if (!checkpoint.ask || cancelling || (answering && (yes || !waitingForPasskey))) return;
    // Keep the original request pending until the server accepts cancellation.
    // If the network drops, Cancel remains available and a second prompt cannot start.
    const cancel = !yes && waitingForPasskey;
    const pendingRound = cancel ? answerRound.current : ++answerRound.current;
    let round = pendingRound;
    if (cancel) setCancelling(true);
    else setAnswering(yes ? "accept" : "decline");
    setError("");
    try {
      await api.browserAnswer(checkpoint.ask.id, yes, always);
      if (round !== answerRound.current) return;
      round = ++answerRound.current;
      // The next passkey prompt can have the same account and button labels.
      // Keep this answer disabled until the refreshed question takes its place.
      setAnswering("settling");
      setCancelling(false);
      await onSignedIn();
      if (round === answerRound.current) onClose();
    } catch (e) {
      if (round === answerRound.current) setError(errorText(e));
    } finally {
      if (round === answerRound.current) {
        if (cancel) setCancelling(false);
        if (!cancel || round !== pendingRound) setAnswering(null);
      }
    }
  };

  const openWindow = () =>
    run(async () => {
      setWindowId(await openBrowserWindow(checkpoint.profile_id, checkpoint.url));
    });

  const windowDone = () =>
    run(async () => {
      await api.browserWindowDone(windowId!);
      setWindowId(null);
      const { observation } = await api.browserState(sessionId);
      if (!observation.auth_gate) return finish();
      setError(`${site} still asks for a sign-in.`);
    });

  if (connecting) {
    return <ConnectLogin key={sessionId + checkpoint.url} url={checkpoint.url} keychain={keychain}
      onClose={() => setConnecting(false)}
      onConnected={one => {
        setConnecting(false);
        void signIn({ sign_in_id: one.id });
      }} />;
  }

  const canAlwaysAllow = ask?.wants === "sign_in" && !ask.saved_for && !ask.by_fingerprint && Boolean(ask.sign_in_id);
  const yesNo = (yes: string) => (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <button type="button" disabled={cancelling || (!!answering && !waitingForPasskey)} onClick={() => void answer(false)} className={quietButton}>
        {waitingForPasskey ? "Cancel passkey" : "Not now"}
      </button>
      {canAlwaysAllow && (
        <button type="button" disabled={cancelling || !!answering} onClick={() => void answer(true, true)} className={quietButton}>
          Always allow
        </button>
      )}
      <button type="button" disabled={cancelling || !!answering} onClick={() => void answer(true)} className={mainButton}>
        {waitingForPasskey ? "Waiting for your passkey…" : yes}
      </button>
    </div>
  );
  const text = "text-[12.5px] leading-relaxed text-[var(--fg)]";
  // Any site of the same owner could ask for it, and not all of them are the owner's to trust.
  const otherSite = ask?.saved_for && (
    <p className={text}>
      You saved this for <b>{ask.saved_for}</b>. This page is <b>{ask.site}</b>.
    </p>
  );

  return (
    <Modal title={ask?.wants === "new_passkey" ? `Save a passkey for ${site}` : `Sign in to ${site}`} onClose={onClose}>
      <div data-sign-in-sheet="true" className="space-y-4 text-xs">
        {error && (
          <div role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] break-words text-[var(--danger)]">
            {error}
          </div>
        )}

        {ask?.by_fingerprint ? (
          <>
            <p className={`flex items-center gap-2.5 ${text}`}>
              <Fingerprint className="h-5 w-5 shrink-0 text-[var(--accent)]" />
              {ask.keeper ? `Confirm this on the screen of ${ask.keeper}` : "Your computer asks for your fingerprint"}{ask.account && ` for ${ask.account}`}.
            </p>
            {otherSite}
          </>
        ) : ask?.wants === "own_passkey" ? (
          <>
            <p className={text}>An agent wants to sign in with your passkey. A Chrome window comes up for it and closes again.</p>
            {yesNo("Use my passkey")}
          </>
        ) : ask ? (
          <>
            <p className={text}>
              {ask.wants === "new_passkey" ? "An agent can then sign in" : "An agent wants to sign in"}
              {ask.account && ` as ${ask.account}`}
              {ask.wants === "new_passkey" && ", each time you allow it"}.
            </p>
            {otherSite}
            {yesNo("Allow")}
          </>
        ) : windowId ? (
          <>
            <p className={text}>Sign in using the separate window, then come back here.</p>
            <div className="flex justify-end">
              <button type="button" disabled={busy} onClick={() => void windowDone()} className={mainButton}>
                <Check className="h-3.5 w-3.5" />
                {busy ? "One moment…" : "Done"}
              </button>
            </div>
          </>
        ) : (
          <>
            {!takesPassword && <p className={text}>{gate.reason}.</p>}
            {takesCode && (
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  void signIn({ code: code.trim() });
                }}
                className="flex gap-2"
              >
                <input value={code} onChange={(e) => setCode(e.target.value)} aria-label="Code" placeholder="Code" autoFocus inputMode="numeric" autoComplete="one-time-code" className={textField} />
                <button type="submit" disabled={!code.trim() || busy} className={mainButton}>
                  {busy ? "Signing in…" : "Sign in"}
                </button>
              </form>
            )}
            {gate.sign_ins.map((one) => {
              const Icon = one.kind === "passkey" ? Fingerprint : KeyRound;
              return (
                <button key={one.id} type="button" disabled={busy} onClick={() => void signIn({ sign_in_id: one.id })} className={`w-full ${mainButton}`}>
                  <Icon className="h-4 w-4 shrink-0" />
                  <span className="truncate">
                    {one.account ? `Sign in as ${one.account}` : "Sign in with your passkey"}
                    {one.untested && " (not tested yet)"}
                    {one.site !== gate.domain && ` with what you saved for ${one.site}`}
                  </span>
                </button>
              );
            })}
            {takesPassword && canSave && checkpoint.url.startsWith("https://") && (
              <button type="button" disabled={busy} onClick={() => setConnecting(true)} className={quietButton}>
                <KeyRound className="h-4 w-4" /> Use a saved login
              </button>
            )}
            {takesPassword && reconnect.length > 0 && (
              <div className="space-y-2">
                <p className={text}>Reconnect on this device. Choose your account and sign in again.
                  {!canSave && " This server can’t save a new password."}</p>
                {reconnect.map(name => (
                  <button type="button" key={name} disabled={busy} className={quietButton} onClick={() => {
                    setAccount(name);
                    setPassword("");
                    setHandsFree(false);
                    setSave(canSave);
                  }}>{name}</button>
                ))}
              </div>
            )}
            {takesPassword && (
              <form onSubmit={submit} className="space-y-2.5">
                <input
                  value={account}
                  onChange={(e) => setAccount(e.target.value)}
                  aria-label="Email or user name"
                  placeholder="Email or user name"
                  autoFocus={gate.sign_ins.length === 0}
                  autoComplete="off"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className={textField}
                />
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  aria-label="Password"
                  placeholder="Password"
                  autoComplete="off"
                  className={textField}
                />
                <div className="flex items-center justify-between gap-2">
                  {canSave ? (
                    <div className="space-y-1">
                      <label className="flex items-center gap-2 py-0.5 text-[12px] text-[var(--fg-muted)]">
                        <input type="checkbox" checked={save} onChange={(e) => setSave(e.target.checked)} />
                        Save for next time
                      </label>
                      {save && (
                        <label className="flex items-center gap-2 py-0.5 text-[11.5px] text-[var(--fg-subtle)]">
                          <input type="checkbox" checked={handsFree} onChange={(e) => setHandsFree(e.target.checked)} />
                          Let agents sign in without asking
                        </label>
                      )}
                    </div>
                  ) : (
                    <span />
                  )}
                  <button type="submit" disabled={!password || busy} className={gate.sign_ins.length ? quietButton : mainButton}>
                    {busy ? "Signing in…" : "Sign in"}
                  </button>
                </div>
              </form>
            )}
            <div className="flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-3.5">
              <button type="button" disabled={busy} onClick={() => void openWindow()} className={quietButton}>
                <AppWindow className="h-3.5 w-3.5" />
                Use a separate window
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => {
                  onShowPage(sessionId);
                  onClose();
                }}
                className={quietButton}
              >
                <Eye className="h-3.5 w-3.5" />
                Show the page
              </button>
              {!takesPassword && (
                <button type="button" disabled={busy} onClick={() => void signIn({ done: true })} className={quietButton}>
                  <Check className="h-3.5 w-3.5" />
                  I'm done
                </button>
              )}
              {agentWaits && (
                <button type="button" disabled={busy || !!answering} onClick={() => void answer(false)} className="ml-auto px-1 py-2 text-[11.5px] text-[var(--fg-muted)] hover:text-[var(--fg)]">
                  {waitingForPasskey ? "Cancel passkey" : "Not now"}
                </button>
              )}
            </div>
          </>
        )}
      </div>
    </Modal>
  );
}
