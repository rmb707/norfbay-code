import { useEffect, useState } from "react";
import { ApiError, errorText, jsonFetch } from "../api";
import { Modal } from "../components/Modal";
import { ConfirmButton, PRIMARY, QUIET, SECONDARY, SettingsGroup } from "../components/SettingsRows";
import { Switch } from "../components/Switch";
import { inAPause } from "../hooks/useModalDialog";
import { AnswerOrder } from "../utils/answerOrder";

interface Device {
  id: string;
  name: string;
  address: string;
  last_seen?: string | null;
  /** Whether agents and commands that run there may use this computer too. */
  programs?: boolean;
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
  devices: Device[];
  waiting: Request[];
}

/** The entry for the browsers of this computer itself. */
const isHere = (device: Device) => device.is_here ?? device.id === "here";

const CHANGED = "nb-devices-changed";
/** Said by the app when the daemon reports that a device asked or was let in. */
export const devicesChanged = () => window.dispatchEvent(new Event(CHANGED));

/** Null on any other device: only the computer itself decides who gets in. */
function useDevices() {
  const [known, setKnown] = useState<Known | null>(null);
  const [error, setError] = useState("");
  const [order] = useState(() => new AnswerOrder());
  // One that comes late would ask again about a device that was answered, in place of the one that asks now.
  const show = (asked: number) => (now: Known) => order.accept("devices", asked) && setKnown(now);
  useEffect(() => {
    const look = () => void jsonFetch<Known>("/api/devices").then(show(order.ask()), (e) => {
      if (!(e instanceof ApiError && e.status === 403)) setError(errorText(e));
    });
    look();
    window.addEventListener(CHANGED, look);
    return () => window.removeEventListener(CHANGED, look);
  }, []);
  const change = async (method: "POST" | "PUT" | "DELETE", path: string, body?: unknown) => {
    setError("");
    const asked = order.ask();
    try {
      show(asked)(await jsonFetch<Known>(`/api/devices/${path}`, { method, ...(body !== undefined && { body: JSON.stringify(body) }) }));
    } catch (e) {
      setError(errorText(e));
    }
    devicesChanged();
  };
  return {
    known,
    error,
    allow: ({ id }: { id: string }) => change("POST", `${encodeURIComponent(id)}/allow`),
    remove: ({ id }: { id: string }) => change("DELETE", encodeURIComponent(id)),
    allowPrograms: ({ id }: { id: string }, allowed: boolean) => change("PUT", `${encodeURIComponent(id)}/programs`, { allowed }),
  };
}

/** Asks about a device that opened NB Code and wasn't allowed yet. Whatever asks on this computer itself is only listed
 *  in Settings: it could be any program, and nobody should say yes to one because a question got in the way. */
export function DeviceRequest() {
  const { known, error, allow, remove } = useDevices();
  const [later, setLater] = useState<string[]>([]);
  const [asked, setAsked] = useState("");
  const device = known?.waiting.find(({ id, is_here }) => !is_here && !later.includes(id));
  const id = device?.id;
  useEffect(() => (id ? inAPause(() => setAsked(id)) : undefined), [id]);
  if (!device || asked !== id) return null;
  return (
    <Modal title={device.is_program ? `Allow programs on “${device.name}” to use this computer?` : `Let “${device.name}” use this computer?`} onClose={() => setLater([...later, device.id])}>
      <div data-device-request={device.id} className="space-y-4 text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
        {device.is_program ? (
          <p>Agents and commands there could then do everything you can do here. Only allow it for a computer you trust.</p>
        ) : (
          <p>
            It is signed in to your Tailscale account and asks to open NB Code ({device.address}). Whoever uses it can read your
            projects and run commands here. Allow it only if you are opening NB Code there right now.
          </p>
        )}
        {device.number && (
          <p>
            It shows <strong data-device-number="true" className="font-mono text-[15px] tracking-wider text-[var(--fg)]">{device.number}</strong>.
            Allow it only if you see the same number there.
          </p>
        )}
        {error && <p role="alert" className="text-[var(--danger)]">{error}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" onClick={() => void remove(device)} className={SECONDARY}>Don’t allow</button>
          <button type="button" data-allow-device="true" onClick={() => void allow(device)} className={`${PRIMARY} text-xs`}>Allow</button>
        </div>
      </div>
    </Modal>
  );
}

export function DeviceList() {
  const { known, error, allow, remove, allowPrograms } = useDevices();
  if (!known) return null;
  return (
    <SettingsGroup title="Devices that can use this computer">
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
          <button type="button" aria-label={`Don’t allow ${device.name}`} onClick={() => void remove(device)} className={QUIET}>Don’t allow</button>
          {device.is_here ? (
            // The rows can move just before the click, so it names the number and asks once more.
            <ConfirmButton label={`Allow the browser that shows ${device.number}`} question={`Allow ${device.number}?`} confirm="Allow" onConfirm={() => void allow(device)} className={SECONDARY}>{`Allow ${device.number}`}</ConfirmButton>
          ) : (
            <button type="button" aria-label={`Allow ${device.name}`} onClick={() => void allow(device)} className={SECONDARY}>Allow</button>
          )}
        </div>
      ))}
      {known.devices.length === 0 && known.waiting.length === 0 && <p className="px-3.5 py-3 text-[11.5px] text-[var(--fg-muted)]">None yet. Each one is allowed once, here on this computer.</p>}
      {known.devices.map((device) => (
        <div key={device.id} data-device={device.id} className="flex flex-wrap items-center gap-x-3 gap-y-2 px-3.5 py-2.5">
          <div className="min-w-0 flex-[1_1_8rem]">
            <div className="truncate text-[12.5px] font-medium">{isHere(device) ? "Browsers on this computer" : device.name}</div>
            <div className="text-[11px] text-[var(--fg-subtle)]">
              {device.last_seen ? `Last used ${new Date(device.last_seen).toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}` : "Not used yet"}
            </div>
          </div>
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
