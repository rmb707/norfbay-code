import { useEffect, useState } from "react";
import { X } from "lucide-react";
import { errorText, jsonFetch } from "../api";
import { ConfirmButton, FIELD, QUIET, SECONDARY, SettingsGroup, SettingsRow } from "../components/SettingsRows";
import { Switch } from "../components/Switch";
import { playSubtleChime } from "../utils/notifications";
import { changeAlerts, loadAlerts, mute, useAlerts, type AlertDevice, type AlertRules } from "./alerts";
import { APP_NOTICES, inDesktopApp, inMobileApp, noticeAccess, setSound, turnOff, turnOn, useThisDevice } from "./device";

const KINDS: Array<["needs_you" | "failed" | "watched", string, string]> = [
  ["needs_you", "Approvals and questions", "An agent can't go on without you"],
  ["failed", "Failed replies", "Something went wrong, so the work stands still"],
  ["watched", "Things an agent watches for you", "A pull request that was merged, a deploy, or whatever you asked to hear about"],
];

const LONG: Array<[number, string]> = [[0, "Always"], [20, "After 20 seconds"], [60, "After a minute"], [300, "After 5 minutes"], [900, "After 15 minutes"]];
const seconds = (secs: number) => (secs % 60 ? `After ${secs} seconds` : `After ${secs / 60} minutes`);

const added = new Intl.DateTimeFormat(undefined, { day: "numeric", month: "short", year: "numeric" });

/** Why notices can't be shown here and what to do about it. Empty when they can. */
function obstacle(access: ReturnType<typeof noticeAccess>): string {
  if (access === "denied") return "Blocked for this page. Allow notifications for it in the browser's settings, then come back";
  if (access === "not-installed") return "On an iPhone or iPad, add NB Code to the home screen first and open it from there";
  if (access === "not-secure") return "Browsers only allow them at an address that starts with https";
  return access === "unsupported" ? "This browser can't show notifications" : "";
}

export function NotificationSettings({ onError, onSetUpPhone }: { onError: (message: string) => void; onSetUpPhone: () => void }) {
  const alerts = useAlerts();
  const device = useThisDevice();
  const [busy, setBusy] = useState<string | null>(null);
  const [tested, setTested] = useState(false);
  // Permission can be given in the browser's own settings while this is open.
  const [access, setAccess] = useState(noticeAccess);
  useEffect(() => {
    const look = () => setAccess(noticeAccess());
    window.addEventListener("focus", look);
    loadAlerts().catch((e) => onError(errorText(e)));
    return () => window.removeEventListener("focus", look);
  }, []);

  const attempt = async (what: string, change: () => Promise<unknown>) => {
    setBusy(what);
    onError("");
    try {
      await change();
    } catch (e) {
      onError(errorText(e));
    } finally {
      setBusy(null);
    }
  };

  if (!alerts) return <p role="status" className="px-1 text-xs text-[var(--fg-muted)]">Loading…</p>;

  const { rules, muted_projects, muted_threads } = alerts;
  const setRules = (patch: Partial<AlertRules>) => void attempt("rules", () => changeAlerts("PUT", "rules", { ...rules, ...patch }));
  const isOn = device.way !== null && access === "granted";
  const here = alerts.devices.find((known) => known.id === device.id);
  const others = alerts.devices.filter((known) => known.id !== device.id);
  const muted = [
    ...muted_projects.map((project) => ({ ...project, what: { project_id: project.id }, kind: "Project" })),
    ...muted_threads.map((thread) => ({ ...thread, what: { thread_id: thread.id }, kind: "Thread" })),
  ];

  const toggle = (on: boolean) =>
    attempt("device", async () => {
      setTested(false);
      if (on) await turnOn();
      else await turnOff();
      setAccess(noticeAccess());
    });
  const test = () =>
    attempt("test", async () => {
      await jsonFetch(`/api/alerts/devices/${device.id}/test`, { method: "POST" });
      setTested(true);
    });

  const hint =
    obstacle(access) ||
    (busy === "device" ? "Setting this up. It can take a few seconds"
    : inMobileApp() ? APP_NOTICES
    : !isOn ? "When you are looking at something else, or NB Code is closed"
    : here?.problem ? <span className="text-[var(--danger)]">{here.problem}</span>
    : device.way === "page" && !inDesktopApp() ? "Only while NB Code is open here. This browser's push service can't be used, which would also reach you when it is closed"
    : device.way === "page" ? "Quit NB Code and open it again to finish the update"
    : tested ? "Sent. If nothing shows up, look at the system's own settings for notifications"
    : inDesktopApp() ? "While the desktop app runs, also when its window is closed"
    : "Also when NB Code is closed");

  return (
    <div className="space-y-6">
      <SettingsGroup title="This device">
        <SettingsRow label="Notifications" hint={hint}>
          {here && isOn && (
            <button type="button" data-notice-test="true" disabled={busy !== null} onClick={() => void test()} className={QUIET}>
              Send a test
            </button>
          )}
          {(access === "not-installed" || access === "not-secure") && (
            <button type="button" onClick={onSetUpPhone} className={SECONDARY}>Show how</button>
          )}
          <Switch
            label="Notifications"
            disabled={busy === "device" || (access !== "granted" && access !== "default")}
            value={isOn}
            onChange={(on) => void toggle(on)}
          />
        </SettingsRow>
        <SettingsRow label="Sound" hint="A short tone, once, however many windows are open">
          <button type="button" onClick={() => playSubtleChime("complete")} className={QUIET}>Play it</button>
          <Switch label="Sound" value={device.sound} onChange={(on) => void attempt("sound", () => setSound(on))} />
        </SettingsRow>
        {window.__nbShowsNotices && (
          <SettingsRow label="Show in the menu bar" hint="How many agents work or need you. Closing the window then leaves NB Code running">
            <Switch label="Show in the menu bar" value={alerts.menu_bar} onChange={(on) => void attempt("menu bar", () => changeAlerts("PUT", "menu-bar", { on }))} />
          </SettingsRow>
        )}
      </SettingsGroup>

      <SettingsGroup title="Tell me about" hint="On every device. You never hear about a thread you are looking at.">
        {KINDS.map(([key, label, about]) => (
          <SettingsRow key={key} label={label} hint={about}>
            <Switch label={label} value={rules[key]} onChange={(on) => setRules({ [key]: on })} />
          </SettingsRow>
        ))}
        <SettingsRow label="Finished replies" hint="When they took a while">
          {rules.finished && (
            <select
              aria-label="How long a reply takes before you hear about it"
              value={rules.finished_after_secs}
              onChange={(e) => setRules({ finished_after_secs: Number(e.target.value) })}
              className={FIELD}
            >
              {!LONG.some(([secs]) => secs === rules.finished_after_secs) && (
                <option value={rules.finished_after_secs}>{seconds(rules.finished_after_secs)}</option>
              )}
              {LONG.map(([secs, text]) => <option key={secs} value={secs}>{text}</option>)}
            </select>
          )}
          <Switch label="Finished replies" value={rules.finished} onChange={(finished) => setRules({ finished })} />
        </SettingsRow>
      </SettingsGroup>

      <SettingsGroup>
        <QuietHours hours={rules.quiet_hours} onChange={(quiet_hours) => setRules({ quiet_hours })} />
        <SettingsRow label="Hide details" hint="A notification says that an agent needs you, but not where or why. You answer in NB Code">
          <Switch label="Hide details" value={rules.hide_text} onChange={(hide_text) => setRules({ hide_text })} />
        </SettingsRow>
      </SettingsGroup>

      <SettingsGroup title="Other devices">
        {others.map((other) => (
          <OtherDevice key={other.id} device={other} onForget={() => void attempt(other.id, () => changeAlerts("DELETE", `devices/${other.id}`))} />
        ))}
        <SettingsRow label="Phone or tablet" hint="Install NB Code there and answer your agents from anywhere">
          <button type="button" onClick={onSetUpPhone} className={SECONDARY}>Set up</button>
        </SettingsRow>
      </SettingsGroup>

      {muted.length > 0 && (
        <SettingsGroup title="Muted">
          {muted.map(({ id, title, what, kind }) => (
            <SettingsRow key={id} label={title} hint={kind}>
              <button type="button" aria-label={`Unmute ${title}`} onClick={() => void attempt(id, () => mute(what, false))} className={QUIET}>
                Unmute
              </button>
            </SettingsRow>
          ))}
        </SettingsGroup>
      )}
    </div>
  );
}

function OtherDevice({ device, onForget }: { device: AlertDevice; onForget: () => void }) {
  return (
    <SettingsRow
      label={device.name}
      hint={device.problem ? <span className="text-[var(--danger)]">{device.problem}</span> : `Since ${added.format(new Date(device.added_at))}`}
    >
      <ConfirmButton label={`Remove ${device.name}`} question="No more notifications there?" onConfirm={onForget} className={QUIET}>
        <X aria-hidden className="h-3.5 w-3.5" />
      </ConfirmButton>
    </SettingsRow>
  );
}

function QuietHours({ hours, onChange }: { hours: AlertRules["quiet_hours"]; onChange: (hours: AlertRules["quiet_hours"]) => void }) {
  // A time is only complete, and only makes sense, once both parts were typed.
  const [draft, setDraft] = useState(hours);
  useEffect(() => setDraft(hours), [hours]);
  const save = () => {
    if (draft.from && draft.to && draft.from !== draft.to) {
      if (draft.from !== hours.from || draft.to !== hours.to) onChange(draft);
    } else setDraft(hours);
  };
  const time = (part: "from" | "to", label: string) => (
    <input
      type="time"
      aria-label={label}
      value={draft[part]}
      onChange={(e) => setDraft({ ...draft, [part]: e.target.value })}
      onBlur={save}
      onKeyDown={(e) => e.key === "Enter" && save()}
      className={`${FIELD} tabular-nums`}
    />
  );
  return (
    <>
      <SettingsRow label="Quiet hours" hint="What still needs you when they end is shown then">
        <Switch label="Quiet hours" value={hours.on} onChange={(on) => onChange({ ...hours, on })} />
      </SettingsRow>
      {hours.on && <SettingsRow label="From">{time("from", "Quiet from")}</SettingsRow>}
      {hours.on && <SettingsRow label="Until">{time("to", "Quiet until")}</SettingsRow>}
    </>
  );
}
