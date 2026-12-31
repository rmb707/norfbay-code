import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { Fingerprint, KeyRound, Trash2 } from "lucide-react";
import { api, errorText } from "../api";
import { passwordHost } from "../browser/passwordSelection";
import { bringPasswords } from "../browser/passwordFile";
import type { OlderPassword, SavedSignIn } from "../types";
import { ConnectLogin } from "./ConnectLogin";
import { ActionDialog } from "./ActionDialog";

const quiet = "h-8 shrink-0 rounded-lg border border-[var(--border)] px-2.5 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45";
const field = "h-8 w-full min-w-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none";
/** Longer lists can be searched. */
const MANY = 8;
const CHECK_EVERY = 4000;

const EMPTY = { site: "", account: "", password: "", code_key: "", hands_free: false };

/** The passwords and passkeys that agents sign in with once their owner agrees. Nothing here shows a password. */
export function SignIns({ onNotify, onOpenSite }: { onOpenSite: (url: string) => void; onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void }) {
  const [list, setList] = useState<SavedSignIn[] | null>(null);
  const [reconnect, setReconnect] = useState<SavedSignIn[]>([]);
  const [byFingerprint, setByFingerprint] = useState(true);
  const [canSave, setCanSave] = useState(false);
  const [older, setOlder] = useState<OlderPassword[]>([]);
  const [failed, setFailed] = useState("");
  const [connecting, setConnecting] = useState(false);
  const [keychain, setKeychain] = useState(false);
  /** The Mac that keeps the keys and asks for the owner's yes, when it is another computer. */
  const [keeper, setKeeper] = useState("");
  const [filter, setFilter] = useState("");
  const [adding, setAdding] = useState<typeof EMPTY | null>(null);
  const [removing, setRemoving] = useState<SavedSignIn | OlderPassword | null>(null);
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<SavedSignIn[] | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  const load = useCallback(async () => {
    try {
      const saved = await api.signIns();
      setList(saved.sign_ins);
      setReconnect(saved.reconnect ?? []);
      setByFingerprint(saved.by_fingerprint);
      setCanSave(saved.can_save);
      setKeychain(Boolean(saved.site_keychain));
      setKeeper(saved.keeper ?? "");
      setFailed("");
    } catch (err) {
      setFailed(errorText(err));
    }
  }, []);
  // Others are saved elsewhere: in the window that signs in to a page, or by a site that makes a passkey.
  useEffect(() => {
    void load();
    const timer = window.setInterval(() => !document.hidden && void load(), CHECK_EVERY);
    return () => window.clearInterval(timer);
  }, [load]);
  // Nothing adds to these any more. Without them there is nothing to show, so a problem with the Keychain isn't told.
  const loadOlder = useCallback(() => api.olderPasswords().then(({ older }) => setOlder(older), () => {}), []);
  useEffect(() => void loadOlder(), [loadOlder]);

  const work = async (failed: string, action: () => Promise<string>) => {
    setBusy(true);
    try {
      onNotify(await action(), { tone: "success" });
      await load();
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
    } finally {
      setBusy(false);
    }
  };

  const save = (e: FormEvent) => {
    e.preventDefault();
    if (!adding) return;
    void work("The sign-in could not be saved", async () => {
      const { sign_in } = await api.signInSave({
        site: adding.site,
        account: adding.account,
        password: adding.password,
        code_key: adding.code_key || undefined,
        hands_free: adding.hands_free,
      });
      setAdding(null);
      return `Saved for ${sign_in.site}`;
    });
  };

  const toggleHandsFree = (one: SavedSignIn) =>
    work("Could not update sign-in", async () => {
      const next = !one.hands_free;
      await api.signInSetHandsFree(one.id, next);
      return next ? `Agents can sign in to ${one.site} without asking` : `${one.site} will ask each time again`;
    });

  // Only the IDs shown at the start of review. A later import or a replacement must not inherit an earlier decision.
  const approveReviewed = async () => {
    if (!review || busy) return;
    await work("Nothing was allowed", async () => {
      await api.signInsAllow(review.map(({ id }) => id));
      return "Updated the reviewed sign-ins";
    });
    setReview(null);
  };

  const bringIn = (file: File) => work("The passwords could not be imported", () => bringPasswords(file));

  const move = (one: OlderPassword) =>
    work("The password could not be moved", async () => {
      await api.olderPasswordMove(one);
      await loadOlder();
      return `Moved ${one.account} for ${one.site}`;
    });

  const remove = (one: SavedSignIn | OlderPassword) =>
    work("The sign-in could not be deleted", async () => {
      await ("id" in one ? api.signInRemove(one.id) : api.olderPasswordRemove(one));
      setRemoving(null);
      await loadOlder();
      return `Deleted ${one.account || "the passkey"} for ${one.site}`;
    });

  const eligible = (list ?? []).filter(one => one.kind === "password" && !one.hands_free && !one.untested &&
    !!one.account && !!one.site && passwordHost(one.site) === one.site);
  const query = filter.trim().toLowerCase();
  const shown = (list ?? []).filter((one) => `${one.site} ${one.account}`.toLowerCase().includes(query));
  return (
    <section aria-label="Sign-ins" className="space-y-2">
      <div className="flex items-center gap-1.5">
        <h3 className="min-w-0 flex-1 font-semibold text-[var(--fg)]">Sign-ins</h3>
        {canSave && (
          <>
            <button type="button" disabled={busy} className="nb-tool-btn" onClick={() => setConnecting(true)}>Connect login</button>
            <button type="button" disabled={busy} aria-expanded={Boolean(adding)} onClick={() => setAdding(adding ? null : EMPTY)} className="nb-tool-btn">
              Add
            </button>
            <button type="button" disabled={busy} title="A list of passwords (.csv) that Apple Passwords, Chrome or a password app exported" onClick={() => fileRef.current?.click()} className="nb-tool-btn">
              Import
            </button>
          </>
        )}
        <input
          ref={fileRef}
          type="file"
          accept=".csv,text/csv"
          hidden
          aria-label="File with passwords"
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = "";
            if (file) void bringIn(file);
          }}
        />
      </div>

      {eligible.length > 1 && (
        <button type="button" className={quiet} disabled={busy} data-review-logins onClick={() => setReview(eligible)}>
          Review access for {eligible.length} logins
        </button>
      )}
      {review && (
        <ActionDialog title="Allow agents to sign in without asking?" icon={<KeyRound className="h-4 w-4" />}
          busy={busy} onClose={() => setReview(null)}
          footer={<button type="button" disabled={busy} data-approve-logins onClick={() => void approveReviewed()}
            className="rounded-lg bg-[var(--accent)] px-3 py-2 font-medium text-[var(--accent-fg)] disabled:opacity-50">
              {!busy ? "Allow listed logins" : keeper ? `Confirm on ${keeper}…` : "Updating…"}
          </button>}>
          <p>Agents will be able to use these accounts on the exact sites shown. New accounts and other hosts still require approval.</p>
          <ul className="space-y-2">
            {review.map(one => <li key={one.id} className="break-words">
              <b>https://{one.site}</b> · {one.account}{one.has_code && " · includes authenticator codes"}
            </li>)}
          </ul>
          <p>
            {keeper ? <>You confirm the whole list once on the screen of <b>{keeper}</b>, with its password or your fingerprint. </> : byFingerprint && (review.length > 12 ? "You confirm it in parts of 12. " : "You confirm the whole list once. ")}
            To revoke access, choose “Without asking” beside a login.
          </p>
        </ActionDialog>
      )}

      {connecting && <ConnectLogin keychain={keychain} onClose={() => setConnecting(false)}
        onConnected={one => {
          setConnecting(false);
          onNotify(`Connected ${one.account} for ${one.site}`);
          void load();
        }} />}

      {adding && (
        <form onSubmit={save} className="space-y-1.5 rounded-xl border border-[var(--border)] p-2.5">
          {(
            [
              ["site", "Website, such as github.com", "url"],
              ["account", "Email or user name", "text"],
              ["password", "Password", "password"],
              ["code_key", "Authenticator key, if it asks for codes", "password"],
            ] as const
          ).map(([key, label, type]) => (
            <input
              key={key}
              type={type === "url" ? "text" : type}
              inputMode={type === "url" ? "url" : undefined}
              autoFocus={key === "site"}
              autoComplete="off"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              aria-label={label}
              placeholder={label}
              value={adding[key]}
              onChange={(e) => setAdding({ ...adding, [key]: e.target.value })}
              className={field}
            />
          ))}
          <label className="flex items-center gap-2 pt-0.5 text-[11.5px] text-[var(--fg-muted)]">
            <input
              type="checkbox"
              checked={adding.hands_free}
              onChange={(e) => setAdding({ ...adding, hands_free: e.target.checked })}
            />
            Let agents sign in without asking
          </label>
          <div className="flex justify-end gap-1.5 pt-1">
            <button type="button" onClick={() => setAdding(null)} className={quiet}>
              Cancel
            </button>
            <button
              type="submit"
              disabled={busy || !adding.site.trim() || !adding.account.trim() || !adding.password}
              className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45"
            >
              Save
            </button>
          </div>
        </form>
      )}

      {reconnect.length > 0 && (
        <div data-reconnect-logins className="space-y-2 rounded-xl border border-[var(--border)] p-3">
          <h4 className="font-medium text-[var(--fg)]">Reconnect on this device</h4>
          <p className="leading-relaxed text-[var(--fg-muted)]">
            The server can’t unlock these sign-ins. Previous permissions do not transfer.
            {canSave ? " Add the account again to protect it here." : keeper ? ` ${keeper}, the Mac that keeps your sign-ins, doesn’t answer. Check that it is on and that you are logged in there.` : " Sign in directly on the site. This server can’t save a replacement."}
          </p>
          {reconnect.map(one => (
            <div className="flex flex-wrap items-center gap-2" key={one.id}>
              <div className="min-w-0 flex-1">
                <p className="truncate">{one.site}</p>
                <p className="truncate text-[var(--fg-muted)]">{one.account} · {one.kind === "password" ? "Password" : "Passkey"}</p>
              </div>
              {(!canSave || one.kind === "passkey") && one.site && passwordHost(one.site) === one.site && (
                <button type="button" className={quiet} disabled={busy} onClick={() => onOpenSite("https://" + one.site + "/")}>
                  Open site
                </button>
              )}
              {canSave && one.kind === "password" && (
                <button type="button" className={quiet} disabled={busy}
                  onClick={() => setAdding({ ...EMPTY, site: one.site, account: one.account })}>Reconnect</button>
              )}
              <button type="button" disabled={busy} className={quiet} onClick={() => setRemoving(one)}>Delete</button>
            </div>
          ))}
        </div>
      )}
      {failed && !list ? (
        <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">
          {failed}
        </p>
      ) : list?.length === 0 && reconnect.length > 0 ? null : list?.length === 0 && !adding ? (
        <p className="leading-relaxed text-[var(--fg-muted)]">
          {canSave
            ? `Save a password here and your agents can sign in with it. ${keeper ? `You confirm it on ${keeper} each time` : byFingerprint ? "You give your fingerprint each time" : "You are asked each time"}, and NB Code types it for them.`
            : keeper
            ? `${keeper}, the Mac that keeps your sign-ins, doesn't answer. Check that it is on and that you are logged in there.`
            : "This computer can't ask for your fingerprint or password, so no passwords are kept here. When an agent needs a site, you sign in yourself."}
        </p>
      ) : (
        <>
          {(list?.length ?? 0) > MANY && <input value={filter} onChange={(e) => setFilter(e.target.value)} aria-label="Find a sign-in" placeholder="Find" className={field} />}
          <ul className="max-h-72 overflow-y-auto">
            {shown.map((one) => {
              const Icon = one.kind === "passkey" ? Fingerprint : KeyRound;
              return (
                <li key={one.id} className="group flex items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-hover)]">
                  <Icon className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" aria-label={one.kind === "passkey" ? "Passkey" : "Password"} />
                  <span className="min-w-0 truncate text-[var(--fg)]">{one.site}</span>
                  <span className="min-w-0 flex-1 truncate text-[11px] text-[var(--fg-subtle)]">
                    {one.account}
                    {one.has_code && " · with code"}
                    {one.untested && " · not tested yet"}
                  </span>
                  <button
                    type="button"
                    disabled={busy}
                    aria-pressed={Boolean(one.hands_free)}
                    title={one.hands_free ? "Agents sign in on this exact site without asking. Click to ask each time" : "Click to let agents sign in on this exact site without asking"}
                    onClick={() => void toggleHandsFree(one)}
                    className={one.hands_free ? "h-6 shrink-0 rounded-md border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-2 text-[10.5px] font-medium text-[var(--accent)] hover:brightness-110 disabled:opacity-45" : "h-6 shrink-0 rounded-md border border-[var(--border)] px-2 text-[10.5px] text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45"}
                  >
                    {one.hands_free ? "Without asking" : "Ask each time"}
                  </button>
                  <button type="button" aria-label={`Delete ${one.account} for ${one.site}`} title="Delete" onClick={() => setRemoving(one)} className="nb-tool-btn -my-1 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 pointer-coarse:opacity-100">
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </li>
              );
            })}
          </ul>
          {query && shown.length === 0 && <p className="py-2 text-center text-[var(--fg-subtle)]">Nothing matches.</p>}
        </>
      )}

      {older.length > 0 && (
        <div className="space-y-1.5 rounded-xl border border-[var(--border)] p-2.5">
          <p className="leading-relaxed text-[var(--fg-muted)]">
            An earlier version saved {older.length === 1 ? "this password" : "these passwords"} in the Keychain, where other programs can read {older.length === 1 ? "it" : "them"}.
            {canSave && ` Move ${older.length === 1 ? "it" : "them"} here to use ${older.length === 1 ? "it" : "them"} again.`}
          </p>
          <ul aria-label="Passwords from an earlier version">
            {older.map((one) => (
              <li key={`${one.site} ${one.account}`} className="flex items-center gap-2 py-1">
                <span className="min-w-0 truncate text-[var(--fg)]">{one.site}</span>
                <span className="min-w-0 flex-1 truncate text-[11px] text-[var(--fg-subtle)]">{one.account}</span>
                {canSave && (
                  <button type="button" disabled={busy} aria-label={`Move ${one.account} for ${one.site}`} onClick={() => void move(one)} className={quiet}>
                    Move
                  </button>
                )}
                <button type="button" disabled={busy} aria-label={`Delete ${one.account} for ${one.site} from the Keychain`} onClick={() => setRemoving(one)} className={quiet}>
                  Delete
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}

      {removing && (
        <ActionDialog
          title={"kind" in removing && removing.kind === "passkey" ? "Delete this passkey?" : "Delete this password?"}
          icon={<Trash2 className="h-4 w-4 text-[var(--danger)]" />}
          busy={busy}
          onClose={() => setRemoving(null)}
          footer={
            <button type="button" disabled={busy} onClick={() => void remove(removing)} className="h-8 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] hover:brightness-110 disabled:opacity-45">
              {busy ? "Deleting…" : "Delete"}
            </button>
          }
        >
          <p>
            {"id" in removing ? "Your agents can no longer sign in to" : "The Keychain no longer has it for"} {removing.site}
            {removing.account && ` as ${removing.account}`}
            {"id" in removing && " with it"}.
          </p>
          {"kind" in removing && removing.kind === "passkey" && <p className="text-[var(--fg-muted)]">It exists only here. Make sure you have another way to sign in to this site first. It can't be undone.</p>}
        </ActionDialog>
      )}
    </section>
  );
}
