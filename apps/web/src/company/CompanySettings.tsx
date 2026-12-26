import { type FormEvent, type ReactNode, useCallback, useEffect, useState } from "react";
import { Bot, Download, Loader2, Search, ShieldCheck, ShieldX } from "lucide-react";
import { errorText } from "../api";
import { ConfirmButton, FIELD, PRIMARY, QUIET, SECONDARY, SettingsGroup, SettingsRow } from "../components/SettingsRows";
import { CopyButton } from "../components/CopyButton";
import { Switch } from "../components/Switch";
import { Failure } from "../pulls/parts";
import { download } from "../usage/usage";
import { type ActivityEntry, company, type Company, openSignIn } from "./company";
import { hostOf } from "./CompanyGate";

const when = (at: string) => new Date(at).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
const words = (text: string) => text.split(/[,\n]/).map((word) => word.trim()).filter(Boolean);

/** Signing in with a company account, and the record of what is done here. */
export function CompanySettings({ onNotify }: { onNotify: (message: string) => void }) {
  const [about, setAbout] = useState<Company | null>(null);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState(false);
  const load = useCallback(() => company.about().then(setAbout, (e) => setError(errorText(e))), []);
  useEffect(() => void load(), [load]);
  const change = (work: Promise<Company>, done: string) => {
    setError("");
    work.then(
      (next) => {
        setAbout(next);
        onNotify(done);
      },
      (e) => setError(errorText(e)),
    );
  };
  if (!about) return error ? <Failure>{error}</Failure> : <p role="status" className="py-8 text-center text-xs text-[var(--fg-muted)]">Loading…</p>;
  const { sign_in: signIn, person, managed } = about;
  return (
    <div className="space-y-6">
      {managed && (
        <p className="rounded-xl bg-[var(--accent-soft)] px-3.5 py-2.5 text-[12px]">{about.name || "Your company"} sets this for you. Ask your IT team to change it.</p>
      )}
      {error && <Failure>{error}</Failure>}
      <SettingsGroup
        title="Company sign-in"
        hint={`Works with Okta, Microsoft Entra, Google Workspace and other services that speak OpenID Connect. ${
          managed ? "An administrator of this computer can go around it." : "Set up here, it can be removed by whoever uses this account. The file for every computer prevents that."
        }`}
      >
        {!signIn ? (
          !editing && (
            <SettingsRow label="Sign in with a company account" hint="Off">
              <button type="button" data-company-set-up="true" onClick={() => setEditing(true)} className={SECONDARY}>Set up</button>
            </SettingsRow>
          )
        ) : (
          <>
            <SettingsRow label={person ? person.name : "Nobody is signed in"} hint={person && `${person.email}, until ${when(person.until)}`}>
              <ConfirmButton label="Sign out" question="This stops running agents." confirm="Sign out" className={SECONDARY} onConfirm={() => change(company.signOut(), "Signed out")}>
                Sign out
              </ConfirmButton>
            </SettingsRow>
            <SettingsRow
              label={`${about.name || "Company"} at ${hostOf(signIn.issuer)}`}
              hint={[
                signIn.domains.length ? `Only ${signIn.domains.join(", ")}` : "Everybody it lets in",
                signIn.groups.length > 0 && `in ${signIn.groups.join(" or ")}`,
                `again after ${signIn.hours} hours`,
              ].filter(Boolean).join(", ")}
            >
              {!managed && !editing && (
                <>
                  <button type="button" onClick={() => setEditing(true)} className={QUIET}>Change</button>
                  <ConfirmButton label="Turn off company sign-in" question="Anybody at this computer can use it then." confirm="Turn off" className={QUIET} onConfirm={() => change(company.turnOff(), "Company sign-in is off")}>
                    Turn off
                  </ConfirmButton>
                </>
              )}
            </SettingsRow>
          </>
        )}
        {editing && (
          <SignInForm
            about={about}
            onCancel={() => setEditing(false)}
            onDone={(next) => {
              setAbout(next);
              setEditing(false);
              onNotify("Company sign-in is on");
            }}
          />
        )}
      </SettingsGroup>
      <LogSettings key={`${about.activity.keep_days} ${about.activity.send_to}`} about={about} change={change} />
      {about.activity.on && <ActivityLog />}
      {!managed && (signIn || about.activity.on) && <ForEveryComputer />}
    </div>
  );
}

function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="block space-y-1 text-xs">
      <span className="font-medium">{label}</span>
      {children}
      {hint && <span className="block text-[11px] text-[var(--fg-subtle)]">{hint}</span>}
    </label>
  );
}

function SignInForm({ about, onCancel, onDone }: { about: Company; onCancel: () => void; onDone: (about: Company) => void }) {
  const now = about.sign_in;
  /** The person is on the page of the service. The settings count once they come back from there. */
  const [waitsSince, setWaitsSince] = useState<{ until: string | null } | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!waitsSince) return;
    const timer = window.setInterval(() => {
      company.about().then((next) => {
        if (next.failed) {
          setError(next.failed);
          setWaitsSince(null);
        } else if (next.person && next.person.until !== waitsSince.until) onDone(next);
      }, () => {});
    }, 1000);
    return () => window.clearInterval(timer);
  }, [waitsSince, onDone]);
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const get = (name: string) => String(data.get(name) ?? "").trim();
    setError("");
    const secret = get("secret");
    openSignIn({
      name: get("name"),
      sign_in: {
        issuer: get("issuer"),
        client_id: get("client"),
        domains: words(get("domains")),
        groups: words(get("groups")),
        hours: Number(get("hours")),
        ...(secret && { client_secret: secret }),
      },
    }).then(() => setWaitsSince({ until: about.person?.until ?? null }), (err) => setError(errorText(err)));
  };
  const plain = { className: `${FIELD} w-full`, autoComplete: "off", spellCheck: false } as const;
  return (
    <form data-company-form="true" onSubmit={submit} className="space-y-3 px-3.5 py-3.5">
      <Field label="Company"><input name="name" defaultValue={about.name} placeholder="Acme" {...plain} /></Field>
      <Field label="Address of your sign-in service" hint="Okta: https://acme.okta.com. Entra: https://login.microsoftonline.com/<tenant ID>/v2.0. Google: https://accounts.google.com">
        <input name="issuer" required defaultValue={now?.issuer} autoCapitalize="none" {...plain} />
      </Field>
      <Field label="Client ID" hint={<>Add NB Code there as a native or desktop app that comes back to <code>http://localhost:{location.port || "7337"}/api/company/callback</code></>}>
        <input name="client" required defaultValue={now?.client_id} {...plain} />
      </Field>
      <Field label="Client secret" hint={now?.has_secret ? "One is saved. Leave this empty to keep it." : "Only Google needs one."}>
        <input name="secret" type="password" {...plain} />
      </Field>
      <Field label="Email domains" hint="With commas between them. Leave it empty to let in everybody your service lets in.">
        <input name="domains" defaultValue={now?.domains.join(", ")} placeholder="acme.com" autoCapitalize="none" {...plain} />
      </Field>
      <Field label="Groups" hint="Being in one of them is enough. The service has to send them along.">
        <input name="groups" defaultValue={now?.groups.join(", ")} {...plain} />
      </Field>
      <Field label="Hours until the next sign-in"><input name="hours" type="number" min={1} max={720} required defaultValue={now?.hours ?? 12} className={`${FIELD} block w-24`} /></Field>
      {error && <Failure>{error}</Failure>}
      {waitsSince && <p role="status" className="text-xs text-[var(--fg-muted)]">Sign in on the page that opened in your browser. This is saved once it works.</p>}
      <div className="flex justify-end gap-2">
        <button type="button" onClick={onCancel} className={QUIET}>Cancel</button>
        <button type="submit" disabled={!!waitsSince} className={`${PRIMARY} inline-flex items-center gap-1.5 text-xs`}>
          {waitsSince && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          Sign in and save
        </button>
      </div>
    </form>
  );
}

function LogSettings({ about, change }: { about: Company; change: (work: Promise<Company>, done: string) => void }) {
  const { on, keep_days: keepDays, send_to: sendTo, has_token: hasToken, sending } = about.activity;
  const [days, setDays] = useState(String(keepDays));
  const [address, setAddress] = useState(sendTo ?? "");
  const [token, setToken] = useState("");
  const same = Number(days) === keepDays && address.trim() === (sendTo ?? "") && !token;
  const save = (next: boolean) =>
    company.setActivity({ on: next, keep_days: Number(days), send_to: address.trim() || null, ...(token && { send_token: token }) });
  return (
    <SettingsGroup title="Activity log" hint="Who did what, when and from which device: sign-ins, approvals, what agents ran, and changes. Never what someone wrote to an agent or what it answered.">
      <SettingsRow label="Keep a log" hint={on ? "Every entry is sealed with the one before it, so changes show" : "Off"}>
        <Switch label="Keep a log" value={on} disabled={about.managed} onChange={(next) => change(save(next), next ? "The log is on" : "The log is off")} />
      </SettingsRow>
      {on && !about.managed && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            change(save(true), "Saved");
          }}
          className="space-y-3 px-3.5 py-3.5"
        >
          <Field label="Days to keep entries"><input type="number" min={1} max={3650} required value={days} onChange={(e) => setDays(e.target.value)} className={`${FIELD} block w-24`} /></Field>
          <Field label="Send to your log system" hint="New entries arrive there within seconds, as JSON. Splunk's HTTP Event Collector works too.">
            <input name="send-to" type="url" value={address} onChange={(e) => setAddress(e.target.value)} placeholder="https://logs.acme.com/nb-code" autoComplete="off" spellCheck={false} className={`${FIELD} w-full`} />
          </Field>
          {address.trim() && (
            <Field label="Its token" hint={hasToken && address.trim() === sendTo ? "One is saved. Leave this empty to keep it." : undefined}>
              <input name="send-token" type="password" value={token} onChange={(e) => setToken(e.target.value)} autoComplete="off" className={`${FIELD} w-full`} />
            </Field>
          )}
          {!same && <div className="flex justify-end"><button type="submit" className={`${PRIMARY} text-xs`}>Save</button></div>}
        </form>
      )}
      {on && sendTo && (
        <SettingsRow
          label={sending?.problem ? "Entries are waiting to be sent" : `Sends to ${hostOf(sendTo)}`}
          hint={sending?.problem ?? (sending?.sent_at ? `Last ${when(sending.sent_at)}` : "Nothing sent yet")}
        />
      )}
    </SettingsGroup>
  );
}

const KINDS: [string, string][] = [["", "Everything"], ["sign_in", "Sign-ins"], ["message", "Messages"], ["turn", "Agents"], ["tool", "What agents ran"], ["approval", "Approvals"], ["change", "Changes"], ["refused", "Refused"]];

function ActivityLog() {
  const [kind, setKind] = useState("");
  const [query, setQuery] = useState("");
  const [rows, setRows] = useState<ActivityEntry[] | null>(null);
  const [more, setMore] = useState(false);
  const [error, setError] = useState("");
  const [checked, setChecked] = useState<{ count: number; wrong: number | null } | null>(null);
  const failed = (e: unknown) => setError(errorText(e));
  useEffect(() => {
    let current = true;
    const load = () =>
      company.activity({ kind, q: query.trim() }).then((found) => {
        if (!current) return;
        setRows(found.rows);
        setMore(found.more);
        setError("");
      }, (e) => current && failed(e));
    const timer = window.setTimeout(load, query ? 250 : 0);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [kind, query]);
  const older = () =>
    company.activity({ kind, q: query.trim(), before: rows?.at(-1)?.id }).then((found) => {
      setRows([...(rows ?? []), ...found.rows]);
      setMore(found.more);
    }, failed);
  const save = (format: "csv" | "jsonl") => void download(`/api/company/activity/export?format=${format}`, `nb-code-activity.${format}`).catch(failed);
  return (
    <SettingsGroup
      title="What happened"
      action={
        <span className="flex gap-1">
          <button type="button" data-activity-check="true" onClick={() => company.check().then(setChecked, failed)} className={QUIET}>Check</button>
          <button type="button" onClick={() => save("csv")} className={`${QUIET} inline-flex items-center gap-1`}><Download className="h-3 w-3" />CSV</button>
          <button type="button" onClick={() => save("jsonl")} className={`${QUIET} inline-flex items-center gap-1`}><Download className="h-3 w-3" />JSON</button>
        </span>
      }
    >
      {checked && (
        <p role="status" data-activity-checked={checked.wrong ? "wrong" : "right"} className={`flex items-center gap-2 px-3.5 py-2.5 text-xs ${checked.wrong ? "text-[var(--danger)]" : "text-[var(--success)]"}`}>
          {checked.wrong ? <ShieldX className="h-4 w-4 shrink-0" /> : <ShieldCheck className="h-4 w-4 shrink-0" />}
          {checked.wrong
            ? `Entry ${checked.wrong} doesn't follow from the one before. Something was changed or taken out there.`
            : `All ${checked.count.toLocaleString()} entries follow from each other. No changes or gaps found.`}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2 px-3.5 py-2.5">
        <label className="relative min-w-0 flex-[1_1_10rem]">
          <Search aria-hidden="true" className="absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--fg-subtle)]" />
          <input type="search" aria-label="Search the log" placeholder="Search people, commands, projects" value={query} onChange={(e) => setQuery(e.target.value)} className={`${FIELD} w-full pl-8`} />
        </label>
        <select aria-label="Kind" value={kind} onChange={(e) => setKind(e.target.value)} className={FIELD}>
          {KINDS.map(([id, label]) => <option key={id} value={id}>{label}</option>)}
        </select>
      </div>
      {error && <div className="p-3"><Failure>{error}</Failure></div>}
      {rows?.length === 0 && <p className="py-8 text-center text-xs text-[var(--fg-muted)]">{query || kind ? "Nothing matches" : "Nothing yet"}</p>}
      {rows && rows.length > 0 && (
        <ul aria-label="Entries" className="max-h-[420px] divide-y divide-[var(--border)] overflow-y-auto">
          {rows.map((row) => (
            <li key={row.id} data-activity={row.kind} className="px-3.5 py-2 text-xs">
              <div className="flex items-baseline gap-3">
                <span className={`min-w-0 flex-1 truncate font-medium ${row.ok ? "" : "text-[var(--danger)]"}`}>
                  {row.agent && <Bot aria-label="Agent" className="mr-1.5 inline h-3.5 w-3.5 align-[-2px] text-[var(--fg-subtle)]" />}
                  {row.what}
                  {!row.ok && row.kind === "change" && " (didn't work)"}
                </span>
                <time dateTime={row.at} title={new Date(row.at).toLocaleString()} className="shrink-0 text-[11px] tabular-nums text-[var(--fg-subtle)]">{when(row.at)}</time>
              </div>
              {row.detail && <p dir="auto" title={row.detail} className="truncate font-mono text-[11px] text-[var(--fg-muted)]">{row.detail}</p>}
              <p className="truncate text-[11px] text-[var(--fg-subtle)]">{[row.agent ? `For ${row.who}` : row.who, row.from, row.project].filter(Boolean).join(" · ")}</p>
            </li>
          ))}
        </ul>
      )}
      {more && <div className="p-2 text-center"><button type="button" onClick={() => void older()} className={QUIET}>Show older</button></div>}
    </SettingsGroup>
  );
}

/** The file with which an IT team sets the same on every computer. */
function ForEveryComputer() {
  const [made, setMade] = useState<{ path: string; text: string; secrets: boolean } | null>(null);
  const [error, setError] = useState("");
  const make = () =>
    company.file().then(({ path, file, leaves_out_secrets: secrets }) => setMade({ path, text: JSON.stringify(file, null, 2), secrets }), (e) => setError(errorText(e)));
  return (
    <SettingsGroup title="For every computer" hint="With this file your device management sets the same everywhere, and people can't change it.">
      {error && <div className="p-3"><Failure>{error}</Failure></div>}
      {!made ? (
        <SettingsRow label="Settings file"><button type="button" data-company-file="true" onClick={() => void make()} className={SECONDARY}>Show</button></SettingsRow>
      ) : (
        <div className="space-y-2 px-3.5 py-3 text-xs">
          <p>
            Put it at <code className="break-all">{made.path}</code>. It has to belong to root, on Windows to an administrator, and nobody else may change it.
            {made.secrets && " Your secrets are left out here: add client_secret or send_token yourself."}
          </p>
          <div className="relative">
            <pre className="overflow-x-auto rounded-lg bg-[var(--bg)] p-3 font-mono text-[11px]">{made.text}</pre>
            <span className="absolute right-1.5 top-1.5"><CopyButton text={made.text} label="Copy" /></span>
          </div>
        </div>
      )}
    </SettingsGroup>
  );
}
