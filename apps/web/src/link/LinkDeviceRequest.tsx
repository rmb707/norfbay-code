/**
 * Global waiting-device approval dialog for NorfBay link.
 * Mounted once at the app root so a waiting device surfaces wherever the person is in NB Code,
 * strictly on the computer itself (never on code.norfbay.ai, Tailscale browsers, or split panes).
 */
import { useCallback, useEffect, useState } from "react";
import { ApiError, errorText } from "../api";
import { Modal } from "../components/Modal";
import { PRIMARY, SECONDARY } from "../components/SettingsRows";
import type { NorfBayAccountState, NorfBayWaitingDevice } from "../web/contracts";
import {
  ACCOUNT_CHANGED,
  accountApi,
  accountChanged,
  isEmbeddedPane,
  isLocalComputer,
  isUnsupportedAccountError,
} from "./accountApi";
import { formatVerificationCode } from "./crypto";

export function LinkDeviceRequest() {
  const [waiting, setWaiting] = useState<NorfBayWaitingDevice[]>([]);
  const [dismissed, setDismissed] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const activeHere = isLocalComputer() && !isEmbeddedPane();

  const load = useCallback(async () => {
    if (!activeHere) return;
    try {
      const account: NorfBayAccountState = await accountApi.get();
      setWaiting(account.signed_in ? account.waiting : []);
      setError("");
    } catch (err) {
      if (isUnsupportedAccountError(err) || (err instanceof ApiError && err.status === 403)) {
        setWaiting([]);
      }
    }
  }, [activeHere]);

  useEffect(() => {
    if (!activeHere) return;
    void load();
    const refresh = () => void load();
    window.addEventListener(ACCOUNT_CHANGED, refresh);
    window.addEventListener("nb-daemon-reconnected", refresh);
    window.addEventListener("focus", refresh);
    return () => {
      window.removeEventListener(ACCOUNT_CHANGED, refresh);
      window.removeEventListener("nb-daemon-reconnected", refresh);
      window.removeEventListener("focus", refresh);
    };
  }, [activeHere, load]);

  if (!activeHere) return null;

  const device = waiting.find((item) => !dismissed.includes(`${item.id}:${item.asked_at}`));
  if (!device) return null;

  const dismissKey = `${device.id}:${device.asked_at}`;

  const respond = async (allow: boolean) => {
    setBusy(true);
    setError("");
    try {
      if (allow) await accountApi.allowDevice(device.id, device.code);
      else await accountApi.removeDevice(device.id);
      await load();
      accountChanged();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title={`Allow ${device.name}?`} onClose={() => setDismissed((prev) => [...prev, dismissKey])}>
      <div data-link-device-request={device.id} className="space-y-4 text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
        <p>
          Allow <span className="font-medium text-[var(--fg)]">{device.name}</span>? It must show this number:
        </p>
        <div
          data-link-device-code="true"
          aria-label={`Verification code ${device.code.split("").join(" ")}`}
          className="rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-4 py-3.5 text-center font-mono text-[32px] font-semibold tracking-[0.2em] tabular-nums text-[var(--fg)] select-all"
        >
          {formatVerificationCode(device.code)}
        </div>
        <p>
          Whoever uses it can read your projects and run commands here. Encrypted between your devices. The relay can't read it.
        </p>
        {error && (
          <p role="alert" className="text-[var(--danger)]">
            {error}
          </p>
        )}
        <div className="flex flex-wrap justify-end gap-2">
          <button
            type="button"
            data-refuse-link-device="true"
            disabled={busy}
            onClick={() => void respond(false)}
            className={`${SECONDARY} touch:min-h-11`}
          >
            Refuse
          </button>
          <button
            type="button"
            data-allow-link-device="true"
            disabled={busy}
            onClick={() => void respond(true)}
            className={`${PRIMARY} text-xs touch:min-h-11`}
          >
            Allow
          </button>
        </div>
      </div>
    </Modal>
  );
}
