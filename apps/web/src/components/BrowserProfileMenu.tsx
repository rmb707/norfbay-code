import { useState } from "react";
import { Check, ChevronDown, Chrome, KeyRound, Plus, Trash2, UserRound } from "lucide-react";
import { api, errorText } from "../api";
import { useMenu } from "../hooks/useMenu";
import { browserProfileName } from "../modelLabels";
import type { BrowserProfileInfo, ProfileCookieDomainSummary, SystemChromeProfileHint } from "../types";
import { ActionDialog } from "./ActionDialog";
import { Tooltip } from "./Tooltip";

const COLORS = [
  ["Blue", "#3b82f6"],
  ["Green", "#10b981"],
  ["Amber", "#f59e0b"],
  ["Pink", "#ec4899"],
  ["Violet", "#8b5cf6"],
  ["Cyan", "#06b6d4"],
] as const;

export const profileColor = (profiles: BrowserProfileInfo[], id?: string) => {
  const at = Math.max(0, profiles.findIndex((p) => p.id === id));
  return profiles[at]?.color || COLORS[at % COLORS.length][1];
};

const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

/** Which profile new tabs use. A profile keeps its own sign-ins, apart from the others. */
export function BrowserProfileMenu({
  profiles,
  chromeAccounts,
  activeId,
  onChanged,
  onAddChromeAccount,
  onCloseTabsOf,
  onNotify,
}: {
  profiles: BrowserProfileInfo[];
  chromeAccounts: SystemChromeProfileHint[];
  activeId: string;
  /** Without its name, which the menu says. */
  onChanged: () => Promise<void>;
  onAddChromeAccount: (account: SystemChromeProfileHint, color: string) => Promise<void>;
  /** A running browser writes its cookies back, so its tabs are closed before they are deleted. */
  onCloseTabsOf: (profileId: string) => Promise<void>;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [name, setName] = useState("");
  const [color, setColor] = useState<string>(COLORS[0][1]);
  const [busy, setBusy] = useState(false);
  const [sites, setSites] = useState<{ id: string; list: ProfileCookieDomainSummary[] | null; error?: string } | null>(null);
  const [ending, setEnding] = useState<{ profile: BrowserProfileInfo; remove: boolean } | null>(null);
  const active = profiles.find((p) => p.id === activeId);
  const activeName = active ? browserProfileName(active.name) : "Profile";

  const run = async (failed: string, action: () => Promise<string | void>) => {
    setBusy(true);
    try {
      const done = await action();
      await onChanged();
      if (done) onNotify(done, { tone: "success" });
      return true;
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
      return false;
    } finally {
      setBusy(false);
    }
  };

  const create = () =>
    run("The profile could not be added", async () => {
      const { profile } = await api.browserCreateProfile({ name: name.trim(), color });
      await api.browserSetProfile(profile.id);
      setName("");
      return `New tabs use “${profile.name}”`;
    });

  const showSites = async (id: string) => {
    if (sites?.id === id) {
      setSites(null);
      return;
    }
    setSites({ id, list: null });
    try {
      const { domains } = await api.browserProfileCookies(id);
      setSites((now) => (now?.id === id ? { id, list: domains } : now));
    } catch (err) {
      setSites((now) => (now?.id === id ? { id, list: null, error: errorText(err) } : now));
    }
  };

  const end = async () => {
    if (!ending) return;
    const { profile, remove } = ending;
    const label = browserProfileName(profile.name);
    const ok = await run(remove ? "The profile could not be deleted" : "The sign-ins could not be removed", async () => {
      await onCloseTabsOf(profile.id);
      if (remove) await api.browserDeleteProfile(profile.id);
      else await api.browserClearProfileCookies(profile.id);
      return remove ? `Deleted the profile “${label}”` : `“${label}” is signed out everywhere`;
    });
    if (!ok) return;
    setSites(null);
    setEnding(null);
  };

  const ask = (profile: BrowserProfileInfo, remove: boolean) => {
    setOpen(false);
    setEnding({ profile, remove });
  };

  const addable = chromeAccounts.filter((h) => !profiles.some((p) => p.name.toLowerCase().includes((h.email || h.name).toLowerCase())));
  const heading = "px-1 pb-1.5 text-[11px] font-semibold text-[var(--fg-subtle)]";

  return (
    <div ref={wrapRef} className="relative min-w-0">
      <Tooltip label="Browser profile" hint="Each profile keeps its own sign-ins" side="bottom" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          aria-label={`Browser profile: ${activeName}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          onClick={() => {
            setOpen(!open);
            void onChanged();
          }}
          className="nb-tool-btn max-w-[150px]"
        >
          <UserRound className="h-3.5 w-3.5 shrink-0" style={{ color: profileColor(profiles, activeId) }} />
          <span className="truncate max-sm:hidden">{activeName}</span>
          <ChevronDown className="h-3 w-3 shrink-0" />
        </button>
      </Tooltip>

      {open && (
        <div
          ref={menuRef}
          role="dialog"
          aria-label="Browser profiles"
          className="nb-pop nb-glass-popover absolute right-0 top-full z-50 mt-2 max-h-[min(520px,70vh)] w-[312px] max-w-[calc(100vw/var(--nb-zoom,1)-24px)] overflow-y-auto rounded-2xl p-2.5 text-[12px] text-[var(--fg)]"
        >
          <div className={heading}>New tabs use</div>
          <div className="space-y-0.5">
            {profiles.map((p) => {
              const selected = p.id === activeId;
              const label = browserProfileName(p.name);
              return (
                <div key={p.id} className="rounded-xl">
                  <div className={`flex items-center gap-0.5 rounded-xl pr-1 transition-colors ${selected ? "bg-[var(--accent-soft)]" : "hover:bg-[var(--surface-hover)]"}`}>
                    <button
                      type="button"
                      aria-pressed={selected}
                      disabled={busy}
                      onClick={() =>
                        void run("The profile could not be changed", async () => {
                          await api.browserSetProfile(p.id);
                          setOpen(false);
                          return `New tabs use “${label}”`;
                        })
                      }
                      className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
                    >
                      <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ backgroundColor: profileColor(profiles, p.id) }} />
                      <span className="min-w-0 flex-1 truncate font-medium">{label}</span>
                      {selected && <Check className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />}
                    </button>
                    <button
                      type="button"
                      aria-label={`Sites with saved sign-ins in ${label}`}
                      title="Sites with saved sign-ins"
                      aria-expanded={sites?.id === p.id}
                      onClick={() => void showSites(p.id)}
                      className="nb-tool-btn"
                    >
                      <KeyRound className="h-3.5 w-3.5" />
                    </button>
                    {p.is_custom && (
                      <button
                        type="button"
                        aria-label={`Delete profile ${label}`}
                        title="Delete profile"
                        onClick={() => ask(p, true)}
                        className="nb-tool-btn hover:text-[var(--danger)]"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                  {sites?.id === p.id && (
                    <div className="space-y-1.5 px-2 py-2 text-[11px] text-[var(--fg-muted)]">
                      {sites.error ? (
                        <div className="text-[var(--danger)]">The sites could not be read: {sites.error}</div>
                      ) : !sites.list ? (
                        <div>Loading…</div>
                      ) : sites.list.length === 0 ? (
                        <div>Not signed in anywhere yet.</div>
                      ) : (
                        <>
                          <ul className="max-h-32 space-y-0.5 overflow-y-auto">
                            {sites.list.map((d) => (
                              <li key={d.domain} className="flex justify-between gap-2">
                                <span className="truncate text-[var(--fg)]">{d.domain}</span>
                                <span className="shrink-0 tabular-nums text-[var(--fg-subtle)]">{plural(d.count, "cookie")}</span>
                              </li>
                            ))}
                          </ul>
                          <button
                            type="button"
                            onClick={() => ask(p, false)}
                            className="rounded-lg px-2 py-1 font-medium text-[var(--danger)] hover:bg-[var(--danger)]/10"
                          >
                            Sign out everywhere…
                          </button>
                        </>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>

          {addable.length > 0 && (
            <div className="mt-2.5 border-t border-[var(--border)] pt-2.5">
              <div className={heading}>Add an account from Google Chrome</div>
              <div className="max-h-28 space-y-0.5 overflow-y-auto">
                {addable.map((account) => (
                  <button
                    key={account.directory}
                    type="button"
                    disabled={busy}
                    onClick={() => void run("The account could not be added", () => onAddChromeAccount(account, COLORS[profiles.length % COLORS.length][1]))}
                    className="flex w-full items-center gap-2 rounded-xl px-2 py-1.5 text-left hover:bg-[var(--surface-hover)] disabled:opacity-45"
                  >
                    <Chrome className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" />
                    <span className="min-w-0 flex-1 truncate">{account.name}</span>
                    {account.email && <span className="max-w-[50%] truncate text-[11px] text-[var(--fg-subtle)]">{account.email}</span>}
                  </button>
                ))}
              </div>
            </div>
          )}

          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (name.trim() && !busy) void create();
            }}
            className="mt-2.5 border-t border-[var(--border)] pt-2.5"
          >
            <div className={heading}>New profile</div>
            <div className="flex items-center gap-1.5">
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Name, such as Work"
                aria-label="Name of the new profile"
                maxLength={78}
                className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none"
              />
              <button
                type="submit"
                disabled={!name.trim() || busy}
                className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-2.5 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45"
              >
                <Plus className="h-3.5 w-3.5" />
                Add
              </button>
            </div>
            <div role="radiogroup" aria-label="Color" className="mt-1.5 flex">
              {COLORS.map(([label, value]) => (
                <button
                  key={value}
                  type="button"
                  role="radio"
                  aria-checked={color === value}
                  aria-label={label}
                  title={label}
                  onClick={() => setColor(value)}
                  className="flex h-7 w-7 items-center justify-center rounded-lg hover:bg-[var(--surface-hover)]"
                >
                  <span
                    className={`h-3.5 w-3.5 rounded-full ${color === value ? "ring-2 ring-[var(--fg)] ring-offset-2 ring-offset-[var(--surface)]" : ""}`}
                    style={{ backgroundColor: value }}
                  />
                </button>
              ))}
            </div>
          </form>
        </div>
      )}

      {ending && (
        <ActionDialog
          title={ending.remove ? "Delete this profile?" : "Sign out everywhere?"}
          icon={ending.remove ? <Trash2 className="h-4 w-4 text-[var(--danger)]" /> : <KeyRound className="h-4 w-4 text-[var(--danger)]" />}
          busy={busy}
          onClose={() => setEnding(null)}
          footer={
            <button
              type="button"
              disabled={busy}
              onClick={() => void end()}
              className="h-8 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] hover:brightness-110 disabled:opacity-45"
            >
              {ending.remove ? (busy ? "Deleting…" : "Delete profile") : busy ? "Signing out…" : "Sign out"}
            </button>
          }
        >
          <p>
            {ending.remove ? "This deletes" : "This removes"} the sign-ins saved in “{browserProfileName(ending.profile.name)}”
            {(ending.profile.cookie_count ?? 0) > 0 ? ` (${plural(ending.profile.cookie_count!, "cookie")})` : ""}. You and your agents will have to
            sign in to those sites again. It can't be undone.
          </p>
          <p className="text-[var(--fg-muted)]">Its open tabs are closed first. Your other profiles stay as they are.</p>
        </ActionDialog>
      )}
    </div>
  );
}
