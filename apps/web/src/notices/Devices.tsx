import { useEffect, useRef, useState } from "react";
import { ApiError, errorText, jsonFetch } from "../api";
import { Modal } from "../components/Modal";
import { ConfirmButton, PRIMARY, QUIET, SECONDARY, SettingsGroup } from "../components/SettingsRows";
import { Switch } from "../components/Switch";
import { inAPause } from "../hooks/useModalDialog";
import { useAlerts } from "./alerts";
import { noticeAccess, showHere, tellWorker, useThisDevice } from "./device";
import { AnswerOrder } from "../utils/answerOrder";

interface Device {
  id: string;
  name: string;
  address: string;
  last_seen?: string | null;
  /** Whether agents and commands that run there may use this computer too. */
  programs?: boolean;
  approver?: boolean;
  trusted_by_owner?: boolean;
  excluded?: boolean;
  /** True for the browsers of this computer itself. */
  is_here?: boolean;
}
interface Request {
  id: string;
  name: string;
  address: string;
  /** An agent or a command on that device, and not its browser. */
  is_program?: boolean;
  /** From this computer itself, where a container can ask as well as a browser. */
  is_here?: boolean;
  /** What the page there shows, so that another app on it can't pass as that page. */
  number?: string | null;
}
interface Known {
  damaged?: boolean;
  own_programs?: boolean | null;
  program_request?: string | null;
  enrolled?: boolean;
  excluded?: {id:string;name:string}[];
  devices?: Device[];
  waiting: Request[];
}

/** The entry for the browsers of this computer itself. */
const isHere = (device: Device) => device.is_here ?? device.id === "here";

const CHANGED = "nb-devices-changed";
/** Said by the app when the daemon reports that a device asked or was let in. */
export const devicesChanged = () => window.dispatchEvent(new Event(CHANGED));

const REVIEW_PATH = "/api/device-requests";
const REQUESTS_PATH = "/?device-requests=1";


/** The server authenticates the enrolled browser. Layout is not authorization. */
function useDevices() {
  const [remote, setRemote] = useState(false);
  const path = remote ? REVIEW_PATH : "/api/devices";
  const [busy, setBusy] = useState(false);
  const [known, setKnown] = useState<Known | null>(null);
  const [error, setError] = useState("");
  const [order] = useState(() => new AnswerOrder());
  // One that comes late would ask again about a device that was answered, in place of the one that asks now.
  const show = (asked: number) => (now: Known) => order.accept("devices", asked) && setKnown(now);
  useEffect(() => {
    const look = () => void jsonFetch<Known>(path, {cache:"no-store"}).then(show(order.ask()), (e) => {
      if (e instanceof ApiError && e.status === 403) {
        setKnown(null);
        if (!remote) setRemote(true);
      } else setError(errorText(e));
    });
    look();
    window.addEventListener(CHANGED, look);
    const resume = () => { if (!document.hidden) look(); };
    document.addEventListener("visibilitychange", resume);
    const timer = remote ? window.setInterval(resume, 8000) : undefined;
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", resume);
      window.removeEventListener(CHANGED, look);
    };
  }, [path, remote]);
  const change = async (method: "POST" | "PUT" | "DELETE", suffix: string, body?: unknown) => {
    if (busy) return;
    setBusy(true);
    setError("");
    const asked = order.ask();
    try {
      show(asked)(await jsonFetch<Known>(`${path}/${suffix}`, { method, ...(body !== undefined && { body: JSON.stringify(body) }) }));
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(false);
    devicesChanged();
  };
  const decide = (request: Request, allow: boolean) => {
    const id = encodeURIComponent(request.id);
    if (remote) return change("POST", `${id}/decide`, { number: request.number, allow });
    return allow ? change("POST", `${id}/allow`) : change("DELETE", id);
  };
  return {
    busy,
    remote,
    enroll: (code: string) => change("POST", "enroll", {code}),
    revoke: (id: string) => change("DELETE", `${encodeURIComponent(id)}/approver`),
    known,
    error,
    allow: (request: Request) => decide(request, true),
    remove: (request: Request) => decide(request, false),
    ownPrograms: (allowed: boolean) => change("PUT", "programs", {allowed}),
    recover: () => change("POST", "recover-owner", {}),
    trust: (id: string, allowed: boolean) => change("PUT", `${encodeURIComponent(id)}/owner`, {allowed}),
    allowPrograms: ({ id }: { id: string }, allowed: boolean) => change("PUT", `${encodeURIComponent(id)}/programs`, { allowed }),
  };
}

/** Asks about a device that opened NB Code and wasn't allowed yet. Whatever asks on this computer itself is only listed
 *  in Settings: it could be any program, and nobody should say yes to one because a question got in the way. */
export function DeviceRequest() {
  const { known, error, allow, remove, remote, busy, ownPrograms } = useDevices();
  const [dismissed, setDismissed] = useState(false);
  const program = remote && known?.own_programs === false && known.program_request;
  useEffect(() => { if (!program) setDismissed(false); }, [program]);
  const notices = useThisDevice();
  const rules = useAlerts()?.rules;
  const shown = useRef(new Set<string>());
  useEffect(() => {
    if (!remote || !known) return;
    const active = new Set(known.waiting.map(d => d.id));
    const closed = [...shown.current].filter(id => !active.has(id));
    if (closed.length) tellWorker({close:closed.map(id => "device-" + id)});
    for (const id of closed) shown.current.delete(id);
    if (!notices.way || !rules?.needs_you || noticeAccess() !== "granted") return;
    const quiet = rules.quiet_hours;
    const time = new Date().toTimeString().slice(0, 5);
    if (quiet.on && (quiet.from <= quiet.to ? time >= quiet.from && time < quiet.to : time >= quiet.from || time < quiet.to)) return;
    for (const d of known.waiting) {
      if (!d.number || shown.current.has(d.id)) continue;
      shown.current.add(d.id);
      const tag = "device-" + d.id;
      void showHere({id:tag, thread_id:tag, title:"Approve a device?", body:rules.hide_text ? "Open NB Code to review a request." : `${d.name} · ${d.number}. Open NB Code to review.`, path:REQUESTS_PATH, silent:!notices.sound});
    }
  }, [remote, known, notices, rules]);
  const [later, setLater] = useState<string[]>([]);
  const [asked, setAsked] = useState("");
  useEffect(() => {
    const onNotice = (e: MessageEvent) => {
      if (e.data?.openPath !== REQUESTS_PATH) return;
      setLater([]);
      devicesChanged();
    };
    navigator.serviceWorker?.addEventListener("message", onNotice);
    return () => navigator.serviceWorker?.removeEventListener("message", onNotice);
  }, []);
  const device = known?.waiting.find(({ id, is_here }) => !is_here && !later.includes(id));
  const id = device?.id;
  useEffect(() => {
    if (known) setLater(before => before.some(id => !known.waiting.some(d => d.id === id))
      ? before.filter(id => known.waiting.some(d => d.id === id)) : before);
  }, [known]);
  useEffect(() => (id ? inAPause(() => setAsked(id)) : undefined), [id]);
  if (!device || asked !== id) {
    if (!program || dismissed) return null;
    return (
      <section data-program-request role="region" aria-label="Program access request"
        className="shrink-0 border-b border-[var(--border)] bg-[var(--surface-elevated)] px-4 py-3 text-xs">
        <div className="mx-auto flex max-w-4xl flex-wrap items-center gap-3">
          <div className="min-w-0 flex-[1_1_21rem]" aria-live="polite">
            <p className="break-words font-medium text-[var(--fg)]">A program on {program} wants to connect</p>
            <p className="mt-1 leading-relaxed text-[var(--fg-muted)]">
              Allow all programs on this device, including MCP clients, to read projects and run commands on the server.
            </p>
            {error && <p role="alert" className="mt-1 text-[var(--danger)]">{error}</p>}
          </div>
          <div className="ml-auto flex items-center gap-2">
            <button type="button" disabled={busy} onClick={() => setDismissed(true)} className={SECONDARY}>Not now</button>
            <button type="button" data-allow-programs disabled={busy}
              onClick={() => void ownPrograms(true)} className={PRIMARY}>Allow programs</button>
          </div>
        </div>
      </section>
    );
  }
  return (
    <Modal title={device.is_program ? `Allow programs on “${device.name}” to use this computer?` : `Let “${device.name}” use this computer?`} onClose={() => setLater([...later, device.id])}>
      <div data-device-request={device.id} className="space-y-4 text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
        {device.is_program ? (
          <p>Agents and commands there could then do everything you can do here. Only allow it for a computer you trust.</p>
        ) : (
          <p>
            It asks to open NB Code ({device.address}). Whoever uses it can read your
            projects and run commands here. Allow it only if you are opening NB Code there right now.
          </p>
        )}
        {device.number && (
          <p>
            Compare this number with the other device.
            <strong data-device-number="true" className="my-2 block text-center font-mono text-3xl tracking-widest text-[var(--fg)]">{device.number}</strong>
            Only allow access if the numbers match.
          </p>
        )}
        {error && <p role="alert" className="text-[var(--danger)]">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" disabled={busy} onClick={() => void remove(device)} className={SECONDARY}>Don’t allow</button>
          <button type="button" data-allow-device="true" disabled={busy} onClick={() => void allow(device)} className={`${PRIMARY} text-xs`}>Allow</button>
        </div>
      </div>
    </Modal>
  );
}

export function DeviceList() {
  const { known, error, allow, remove, allowPrograms, remote, busy, enroll, revoke, trust, recover, ownPrograms } = useDevices();
  const [code, setCode] = useState("");
  const [problem, setProblem] = useState("");
  useEffect(() => {
    if (remote || !code) return;
    const timer = window.setTimeout(() => setCode(""),180000);
    return () => window.clearTimeout(timer);
  },[remote,code]);
  const issue = async () => {
    setProblem("");
    try {
      const reply = await jsonFetch<{code:string}>("/api/devices/approver-code",{method:"POST"});
      setCode(reply.code);
    } catch (e) { setProblem(errorText(e)); }
  };
  if (!known) return null;
  return (
    <SettingsGroup title={remote ? "Device approvals" : "Devices that can use this computer"}>
      {remote && <p className="px-3 pt-3 text-xs leading-relaxed text-[var(--fg-muted)]">
        Owner trust lets apps and programs on your computer use terminals and answer supervised questions.
        To use restricted features, open a fresh one-time link from the server’s <code>nb open</code> command in this app.
        Only a separately approved browser can change Programs on this device.
      </p>}
      {remote && typeof known.own_programs === "boolean" && (
        <div data-own-programs className="space-y-1 p-3 text-xs">
          <label className="flex items-center justify-between gap-3 font-medium">
            Programs on this device
            <Switch label="Programs on this device" value={known.own_programs} disabled={busy} onChange={on => void ownPrograms(on)} />
          </label>
          <p className="leading-relaxed text-[var(--fg-muted)]">Lets all programs here, including MCP clients, read projects and run commands on the server. Off blocks direct MCP access. Programs can still use the terminal through automatic owner access. Turn that off on the server to stop it.</p>
        </div>
      )}
      {remote ? (
        known.enrolled ? <p data-phone-enrolled className="p-3 text-xs">This device can review new browser requests. {known.waiting.length === 0 && "No requests waiting."}</p> :
        <form className="space-y-2 p-3 text-sm" onSubmit={event => {
          event.preventDefault();
          if (code.trim() && !busy) { void enroll(code); setCode(""); }
        }}>
          <label className="block">Enter the setup code from Settings → Phone and tablet → Enable device approvals on the server.
            <input type="password" autoComplete="off" data-phone-approval-code maxLength={12}
              className="mt-2 block w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-3 py-2" value={code}
              onChange={event => setCode(event.target.value)} />
          </label>
          <button type="submit" data-phone-enroll disabled={busy || code.trim().length !== 12} className={PRIMARY}>Enable approvals</button>
        </form>
      ) : (
        <div className="space-y-2 p-3 text-xs">
          <p className="font-medium">Trusted by owner</p>
          <p>Browsers and apps on machines that Tailscale verifies belong to this server’s owner can connect automatically. Programs on those machines can do the same, including answering questions, approving supervised work and running terminal commands. This does not enable the separate Programs switch or device approvals.</p>
          <p>Turn off automatic access to require manual approval. Removing a device also keeps automatic access off.</p>
          <p>Direct requests for secrets and MCP require a one-time link from <code>nb open</code>. Device settings require local access. The terminal runs as the server user and can reach private files, create links and change device access. Only trust machines you would give a shell on this server.</p>
          {known.damaged && <div role="alert" className="space-y-2">
            <p>Automatic access is off because the device list could not be read. Restore a known good list first if you need to keep previous exclusions.</p>
            <ConfirmButton label="Reset automatic access" question="Previously excluded machines may reconnect if their exclusions were lost. Reset automatic access?" confirm="Reset" onConfirm={() => void recover()} className={SECONDARY}>Reset automatic access</ConfirmButton>
          </div> }
          <p>Enable one signed-in app to review matching requests from other devices. Approval privileges alone do not enable Programs.</p>
          {code ? <>
            <p>Enter this once on your device within three minutes.</p>
            <output data-enrollment-code className="block select-text font-mono text-lg tracking-wider">{code}</output>
            <button type="button" className={QUIET} onClick={() => setCode("")}>Hide code</button>
          </> : <button type="button" data-enable-phone-approvals className={SECONDARY} onClick={() => void issue()}>Enable device approvals</button>}
          {problem && <p role="alert">{problem}</p>}
        </div>
      )}
      {known.waiting.map((device) => (
        <div key={device.id} data-waiting-device={device.id} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2.5">
          <div className="min-w-0 flex-[1_1_14rem]">
            <div className="truncate text-[12.5px] font-medium">{device.is_here ? "Something on this computer" : device.name}</div>
            <div className="text-[11px] text-[var(--status-input)]">
              {device.is_here
                ? `Any program or container here could be asking. Allow it only if a browser in front of you shows ${device.number}.`
                : `${device.is_program ? "A program there asks to use this computer" : "Asks to use this computer"}${device.number ? `. It shows ${device.number}` : ""}`}
            </div>
          </div>
          <button type="button" disabled={busy} aria-label={`Don’t allow ${device.name}`} onClick={() => void remove(device)} className={QUIET}>Don’t allow</button>
          {device.is_here ? (
            // The rows can move just before the click, so it names the number and asks once more.
            <ConfirmButton label={`Allow the browser that shows ${device.number}`} question={`Allow ${device.number}?`} confirm="Allow" onConfirm={() => void allow(device)} className={SECONDARY}>{`Allow ${device.number}`}</ConfirmButton>
          ) : (
            <button type="button" disabled={busy} aria-label={`Allow ${device.name}`} onClick={() => void allow(device)} className={SECONDARY}>Allow</button>
          )}
        </div>
      ))}
      {known.devices?.length === 0 && known.waiting.length === 0 && <p className="px-3.5 py-3 text-[11.5px] text-[var(--fg-muted)]">None yet. Each one is allowed once, here on this computer.</p>}
      {!known.damaged && known.excluded?.map(d => (
        <div key={d.id} className="flex items-center gap-3 p-3 text-xs">
          <span className="min-w-0 flex-1 break-words">{d.name} · Automatic access off</span>
          <ConfirmButton label="Restore automatic access" question="Trust this owner’s machine again?" confirm="Restore" onConfirm={() => void trust(d.id,true)} className={SECONDARY}>Restore automatic access</ConfirmButton>
        </div>
      ))}
      {known.devices?.map((device) => (
        <div key={device.id} data-device={device.id} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2.5">
          <div className="min-w-0 flex-[1_1_8rem]">
            <div className="truncate text-[12.5px] font-medium">{isHere(device) ? "Browsers on this computer" : device.name}</div>
            <div className="text-[11px] text-[var(--fg-subtle)]">
              {device.last_seen ? `Last used ${new Date(device.last_seen).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}` : "Not used yet"}
            </div>
          </div>
          {!isHere(device) && <label className="flex items-center gap-2 text-xs">
            {device.trusted_by_owner ? "Trusted by owner" : "Automatic access if owned"}
            <Switch disabled={busy || !!known.damaged} label={`Trust ${device.name} by owner`} value={!known.damaged && !device.excluded} onChange={on => void trust(device.id,on)} />
          </label>}
          {device.approver && <ConfirmButton label="Disable device approvals" question="Stop approvals from this device?" confirm="Disable" onConfirm={() => void revoke(device.id)} className={QUIET}>Disable device approvals</ConfirmButton>}
          {device.programs !== undefined && !isHere(device) && (
            <label title="For agents that work on that computer" className="flex items-center gap-2 text-[11.5px] text-[var(--fg-muted)]">
              Programs on it too
              <Switch label={`Programs on ${device.name} may use this computer too`} value={device.programs} onChange={(on) => void allowPrograms(device, on)} />
            </label>
          )}
          <ConfirmButton label={isHere(device) ? "Sign out the browsers on this computer" : `Remove ${device.name}`} question={isHere(device) ? "Sign them out?" : "Cut it off?"} confirm={isHere(device) ? "Sign out" : "Remove"} onConfirm={() => void remove(device)} className={QUIET}>{isHere(device) ? "Sign out" : "Remove"}</ConfirmButton>
        </div>
      ))}
      {error && <p role="alert" className="px-3.5 py-2 text-[11.5px] text-[var(--danger)]">{error}</p>}
    </SettingsGroup>
  );
}
