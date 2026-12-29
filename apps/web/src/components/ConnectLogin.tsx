import { useRef, useState, type FormEvent } from "react";
import { KeyRound } from "lucide-react";
import { api, errorText } from "../api";
import type { SavedSignIn } from "../types";
import { matchingPasswords, passwordHost } from "../browser/passwordSelection";
import { ActionDialog } from "./ActionDialog";

const field = "h-9 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-3 text-[var(--fg)] focus:border-[var(--accent)]";
const primary = "h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-45";
const secondary = "rounded-lg border border-[var(--border)] px-3 py-2 text-left hover:bg-[var(--surface-hover)] disabled:opacity-45";

/** A person picks a login and approves its destination before anything can use it. */
export function ConnectLogin({ url, keychain, onClose, onConnected }: {
  url?: string;
  keychain: boolean;
  onClose: () => void;
  onConnected: (one: SavedSignIn) => void;
}) {
  const [address, setAddress] = useState(url ? passwordHost(url) : "");
  const site = passwordHost(address.trim());
  const [file, setFile] = useState<File | null>(null);
  const [accounts, setAccounts] = useState<string[] | null>(null);
  const [autofill, setAutofill] = useState(false);
  const [account, setAccount] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  // Autofill can update a field without a React change event. Read it only on explicit review.
  const selected = useRef<string | null>(null);
  const reset = () => {
    selected.current = null;
    setFile(null);
    setAccount("");
    setProblem("");
    setAutofill(false);
    setAccounts(null);
  };
  const find = async () => {
    reset();
    setBusy(true);
    try {
      const found = await api.keychainAccounts(site);
      if (found.site === site) setAccounts(found.accounts);
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const fromFile = async (source: File) => {
    reset();
    setBusy(true);
    try {
      const found = await matchingPasswords(source, site);
      setFile(source);
      setAccounts([...found.keys()]);
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const review = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const entries = new FormData(e.currentTarget);
    const name = String(entries.get("username") ?? "").trim();
    const password = String(entries.get("password") ?? "");
    if (!name || !password) return setProblem("Choose a login with a user name and password.");
    selected.current = password;
    setAccount(name);
    setProblem("");
  };
  const connect = async () => {
    if (!site || !account || busy) return;
    setBusy(true);
    try {
      if (file) {
        const password = (await matchingPasswords(file, site)).get(account);
        if (!password) throw new Error("The selected account is missing. Choose the file again.");
        selected.current = password;
      }
      const result = selected.current === null
        ? await api.connectKeychain(site, account)
        : await api.connectAutoFill(site, account, selected.current);
      selected.current = null;
      onConnected(result.sign_in);
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <ActionDialog title="Connect a saved login" icon={<KeyRound className="h-4 w-4" />} busy={busy}
      onClose={() => { reset(); onClose(); }}
      footer={account ? <button type="button" className={primary} disabled={busy} onClick={() => void connect()}>
        {busy ? "Connecting…" : url ? "Allow and sign in" : "Allow on this site"}
      </button> : null}>
      {account ? <>
        <p>Allow agents to sign in as <b className="break-all">{account}</b> on <b className="break-all">{site}</b> without asking each time?</p>
        <p className="text-[var(--fg-muted)]">NB Code keeps a protected copy on this computer. The original stays in your password manager. You can turn this off in Sign-ins.</p>
        <button type="button" className={secondary} disabled={busy} onClick={reset}>Choose another login</button>
      </> : <>
        {url ? <p>Website <b className="break-all">{site || "needs HTTPS"}</b></p> :
          <label className="block space-y-1"><span>Website</span>
            <input autoFocus autoComplete="off" type="text" inputMode="url" className={field} placeholder="example.com" value={address}
              disabled={busy} onChange={e => { reset(); setAddress(e.target.value); }} />
          </label>}
        {address && !site && <p>Use an HTTPS website without a custom port.</p>}
        {!autofill && <div className="grid gap-2">
          {keychain && <button className={secondary} type="button" disabled={busy || !site} onClick={() => void find()}>
            {busy ? "Checking…" : "Find accounts in Mac Keychain"}
          </button>}
          <label className={secondary + " cursor-pointer"}>
            Choose a Google or Apple password CSV
            <input type="file" className="sr-only" aria-label="Choose a Google or Apple password CSV" accept=".csv,text/csv" disabled={busy || !site}
              onChange={e => {
                const source = e.target.files?.[0];
                e.target.value = "";
                if (source) void fromFile(source);
              }} />
            <span className="mt-0.5 block text-[11px] text-[var(--fg-muted)]">Only the login you approve is saved. Keep the original file private.</span>
          </label>
          {accounts?.length === 0 && <p>No matching login for this site. Try another source.</p>}
          {!!accounts?.length && <p className="text-[var(--fg-muted)]">Choose an account for {site}</p>}
          {accounts?.map(name => <button type="button" key={name} className={secondary + " break-all"} onClick={() => setAccount(name)}>{name}</button>)}
          <button type="button" className={secondary} disabled={busy || !site} onClick={() => { reset(); setAutofill(true); }}>Use password manager AutoFill</button>
        </div>}
        {autofill && <form key={site} autoComplete="on" className="space-y-2" onSubmit={review}>
          <p>Choose the entry for <b className="break-all">{site}</b> from Apple Passwords or Google Password Manager using the field’s AutoFill menu, if available.</p>
          <input className={field} aria-label="Saved user name" name="username" autoComplete="username" autoCapitalize="off" spellCheck={false} required />
          <input className={field} aria-label="Saved password" name="password" type="password" autoComplete="current-password" required />
          <button className={primary} type="submit" disabled={!site}>Review login</button>
        </form>}
      </>}
      {problem && <p className="text-[var(--danger)]" role="alert">{problem}</p>}
    </ActionDialog>
  );
}
