import { KeyRound, Trash2 } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { chip, PRIMARY } from "../components/formStyles";
import { cleanSecret, SecretInput } from "../components/KeychainPromptSheet";
import { Tooltip } from "../components/Tooltip";
import { type ProjectKey, projectKeys } from "./actions";

/** The keys that the commands of a project get. Their values can be entered here, but never read again. */
export function ProjectKeys({ projectId, fromOutside }: { projectId: string; fromOutside: boolean }) {
  const [keys, setKeys] = useState<ProjectKey[] | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [name, setName] = useState<string | null>(null);
  const [value, setValue] = useState("");
  const [removing, setRemoving] = useState("");
  const add = useRef<HTMLButtonElement>(null);

  const show = useCallback(async (asked: Promise<{ keys: ProjectKey[] }>) => {
    setBusy(true);
    setError("");
    try {
      setKeys((await asked).keys);
      return true;
    } catch (e) {
      setError(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  }, []);
  useEffect(() => void show(projectKeys.list(projectId)), [projectId, show]);

  const close = () => {
    setName(null);
    setValue("");
    setError("");
    window.requestAnimationFrame(() => add.current?.focus());
  };
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || !name?.trim() || !value.trim()) return;
    if (await show(projectKeys.add(projectId, name.trim(), cleanSecret(value)))) close();
  };

  const remove = async (env_var: string) => {
    await show(projectKeys.remove(projectId, env_var));
    setRemoving("");
  };

  return (
    <section aria-label="Keys" data-project-keys="true" className="space-y-2">
      <div className="flex items-center justify-between gap-3">
        <h3 className="px-1 text-[11px] font-semibold text-[var(--fg-subtle)]">Keys</h3>
        {name === null && keys && (
          <button ref={add} type="button" onClick={() => setName("")} className={`${chip(false)} inline-flex items-center gap-1.5`}>
            <KeyRound aria-hidden className="h-3.5 w-3.5" /> Add a key
          </button>
        )}
      </div>
      <p className="px-1 leading-relaxed text-[var(--fg-muted)]">
        {fromOutside
          ? "The files here didn't all come from you, and they can change what runs. So this copy doesn't get them."
          : "The commands of this project get them. Your agents see only the names, but code that runs here can read the values, so use test keys."}
      </p>
      {keys && keys.length > 0 && (
        <ul className="divide-y divide-[var(--border)] rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/60">
          {keys.map((key) => (
            <li key={key.env_var} className="flex items-center gap-3 py-1.5 pr-1.5 pl-3.5">
              <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-[var(--fg)]" title={key.env_var}>{key.env_var}</span>
              {removing === key.env_var ? (
                <>
                  <span className="shrink-0 text-[11px] text-[var(--fg-muted)]">Delete it for good?</span>
                  <button type="button" autoFocus disabled={busy} onClick={() => void remove(key.env_var)} className={`${chip(false)} text-[var(--danger)]`}>Delete</button>
                  <button type="button" data-escape onClick={() => setRemoving("")} className={chip(false)}>Keep</button>
                </>
              ) : (
                <>
                  {key.saved ? (
                    <span className="shrink-0 text-[11px] text-[var(--fg-muted)]">Saved</span>
                  ) : (
                    <button type="button" onClick={() => setName(key.env_var)} className={`${chip(false)} shrink-0 text-[var(--warning)]`}>Missing, enter it again</button>
                  )}
                  <Tooltip label="Delete">
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={`Delete ${key.env_var}`}
                      onClick={() => setRemoving(key.env_var)}
                      className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:opacity-40 touch:h-11 touch:w-11"
                    >
                      <Trash2 aria-hidden className="h-3.5 w-3.5" />
                    </button>
                  </Tooltip>
                </>
              )}
            </li>
          ))}
        </ul>
      )}
      {name !== null && (
        <form onSubmit={(e) => void save(e)} className="nb-reveal space-y-2.5 rounded-2xl border border-[var(--border)] px-3.5 py-3">
          <div className="grid gap-2.5 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label htmlFor="nb-key-name" className="block text-[12px] font-medium text-[var(--fg)]">Name</label>
              <input
                id="nb-key-name"
                value={name}
                autoFocus={!name}
                onChange={(e) => setName(e.target.value.replace(/[\s-]+/g, "_").toUpperCase())}
                placeholder="STRIPE_TEST_KEY"
                spellCheck={false}
                autoCapitalize="characters"
                autoComplete="off"
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 font-mono text-[13px] text-[var(--fg)] placeholder-[var(--fg-subtle)] transition focus:border-[var(--accent)] focus:outline-none"
              />
            </div>
            <SecretInput field={{ key: "project-key", label: "Value", service: "", account: "" }} value={value} autoFocus={Boolean(name)} disabled={busy} onChange={setValue} />
          </div>
          <div className="flex justify-end gap-2">
            <button type="button" data-escape onClick={close} className={chip(false)}>Cancel</button>
            <button type="submit" disabled={busy || !name.trim() || !value.trim()} className={PRIMARY}>{busy ? "Saving…" : "Save"}</button>
          </div>
        </form>
      )}
      {error && <p role="alert" className="px-1 text-[var(--danger)]">{error}</p>}
    </section>
  );
}
