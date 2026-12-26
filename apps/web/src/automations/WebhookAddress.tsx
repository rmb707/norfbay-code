import { Eye, EyeOff, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { errorText } from "../api";
import { formatMoment } from "../automationSchedule";
import { LABEL } from "../components/formStyles";
import { ConfirmButton } from "../components/SettingsRows";
import { Tooltip } from "../components/Tooltip";
import type { Automation } from "../types";
import { type AutomationAddress, automationsApi } from "./automations";
import { COPY, Line, PublicAddress } from "./PublicAddress";

/** Where other services reach an automation, and what they sign with. */
export function WebhookAddress({ automationId, signed }: { automationId: string; signed: boolean }) {
  const [address, setAddress] = useState<AutomationAddress | null>(null);
  const [error, setError] = useState("");
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const load = () => void automationsApi.address(automationId).then(setAddress, (e) => setError(errorText(e)));
    const onUpdated = (e: Event) => (e as CustomEvent<Automation>).detail.id === automationId && load();
    load();
    window.addEventListener("nb-automation-updated", onUpdated);
    return () => window.removeEventListener("nb-automation-updated", onUpdated);
  }, [automationId]);
  if (error) return <p role="alert" className="text-[var(--danger)]">{error}</p>;
  if (!address) return <p role="status" className="text-[var(--fg-subtle)]">Loading…</p>;
  return (
    <div data-webhook-address={automationId} className="nb-reveal space-y-2.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
      <div className="space-y-1">
        <p className={LABEL}>Address on this computer</p>
        <Line label="Copy the address" text={`http://127.0.0.1:${address.port}${address.path}`} />
      </div>
      <div className="space-y-1">
        <p className={LABEL}>Secret{signed ? "" : ", if the service can sign"}</p>
        <Line label="Copy the secret" text={address.secret} shown={shown ? address.secret : "•".repeat(24)}>
          <Tooltip label={shown ? "Hide the secret" : "Show the secret"}>
            <button type="button" aria-label={shown ? "Hide the secret" : "Show the secret"} onClick={() => setShown(!shown)} className={COPY}>
              {shown ? <EyeOff aria-hidden className="h-3.5 w-3.5" /> : <Eye aria-hidden className="h-3.5 w-3.5" />}
            </button>
          </Tooltip>
        </Line>
      </div>
      <p role="status" className="text-[var(--fg-muted)]">
        {address.last ? `Last request · ${formatMoment(address.last.at)} · ${address.last.said}` : "No request since NB Code started."}
      </p>
      <PublicAddress label="Let a service on the internet call it" who="the service" port={String(address.port)} path={address.path} />
      <ConfirmButton
        label="New address and secret"
        question="The old ones stop working at once."
        confirm="Make new ones"
        onConfirm={() => void automationsApi.renewAddress(automationId).then(setAddress, (e) => setError(errorText(e)))}
        className={`${COPY} -ml-2`}
      >
        <RefreshCw aria-hidden className="h-3 w-3" /> New address and secret
      </ConfirmButton>
    </div>
  );
}
