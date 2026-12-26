import { ChevronRight } from "lucide-react";
import { type ReactNode, useState } from "react";
import { api } from "../api";
import { CopyButton } from "../components/CopyButton";

export const COPY =
  "inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[11px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11";
/** Another port than the app's own, so that opening this one address opens nothing else. */
const PUBLIC_PORT = 8443;

export function Line({ label, text, shown = text, children }: { label: string; text: string; shown?: string; children?: ReactNode }) {
  return (
    <div className="flex items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--code-bg)] py-0.5 pl-2.5 pr-0.5">
      <code className="min-w-0 flex-1 truncate font-mono text-[11px] text-[var(--fg)]" title={shown}>
        {shown}
      </code>
      {children}
      <CopyButton text={text} title={label} className={COPY} />
    </div>
  );
}

/** How a service on the internet reaches this computer: the one command for it, and the address after that. */
export function PublicAddress({ label, who, port, path }: { label: string; who: string; port: string; path: string }) {
  const [outside, setOutside] = useState(false);
  /** This computer's name in Tailscale. Null when it isn't connected. */
  const [name, setName] = useState<string | null>();
  return (
    <>
      <button
        type="button"
        aria-expanded={outside}
        onClick={() => {
          setOutside(!outside);
          if (name === undefined) api.tailscaleStatus().then((now) => setName(now.connected ? (now.self_dns ?? null) : null), () => setName(null));
        }}
        className="flex items-center gap-1 font-medium text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11"
      >
        <ChevronRight aria-hidden className={`h-3 w-3 transition-transform duration-150 ${outside ? "rotate-90" : ""}`} />
        {label}
      </button>
      {outside && (
        <div className="nb-reveal space-y-1.5 text-[var(--fg-muted)]">
          <p className="leading-relaxed">
            Run this once in a terminal on this computer. With Tailscale, it makes the addresses of automations and of Slack public, and nothing else of NB Code.
          </p>
          <Line label="Copy the command" text={`tailscale funnel --bg --https=${PUBLIC_PORT} --set-path=/api/webhooks http://127.0.0.1:${port}/api/webhooks`} />
          {name === null && <p>Tailscale isn't connected on this computer. Connect it first.</p>}
          {name && (
            <>
              <p>Then give {who} this address:</p>
              <Line label="Copy the public address" text={`https://${name.replace(/\.$/, "")}:${PUBLIC_PORT}${path}`} />
            </>
          )}
        </div>
      )}
    </>
  );
}
