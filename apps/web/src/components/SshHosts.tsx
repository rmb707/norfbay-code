import { useEffect, useState } from "react";
import { AlertTriangle, Check, Loader2, Server } from "lucide-react";
import { api } from "../api";
import { hostFacts, type HostFacts, type Network, type SshHost } from "../machines";
import type { ClusterTarget } from "../types";

interface Known {
  network: Network | null;
  listed: ClusterTarget[];
}

/** What there is to know about the person's other computers, asked anew each time `shown` turns true. `null` until then. */
export function useKnownHosts(shown: boolean): Known | null {
  const [known, setKnown] = useState<Known | null>(null);
  useEffect(() => {
    setKnown(null);
    if (!shown) return;
    let gone = false;
    // What the daemon remembers can be from hours ago, and "Online" from then would be wrong.
    const network = api.tailscaleStatus(true).catch(() => null);
    const listed = api.computerTargets().then((all) => all.targets, () => []);
    void Promise.all([network, listed]).then(([network, listed]) => !gone && setKnown({ network, listed }));
    return () => {
      gone = true;
    };
  }, [shown]);
  return known;
}

const NOTHING_KNOWN: HostFacts = { os: null, role: null, online: null, unmet: [] };
export const factsOf = (host: SshHost, known: Known | null) => (known ? hostFacts(host, known.network, known.listed) : NOTHING_KNOWN);

/** The computers a thread can work on over SSH, each with what is known about it. */
export function SshHosts({ hosts, known, current, busy, onChoose }: { hosts: SshHost[]; known: Known | null; current: string | null; busy: boolean; onChoose: (host: string) => void }) {
  // One that was typed in, or that is no longer in the file.
  const unlisted = current !== null && !hosts.some((host) => host.name === current);
  const all = unlisted ? [{ name: current, address: null, user: null }, ...hosts] : hosts;
  const facts = all.map((host) => factsOf(host, known));
  return (
    <>
      <div role="presentation" className="flex items-center justify-between gap-2 border-t border-[var(--border)] px-2.5 pt-2.5 pb-1 text-[11px] font-medium text-[var(--fg-subtle)]">
        Another computer over SSH
        {!known && all.length > 0 && <Loader2 role="status" aria-label="Checking who is online" className="size-3 shrink-0 animate-spin" />}
      </div>
      <p data-host-needs="true" className="px-2.5 pb-1.5 text-[11px] text-[var(--fg-subtle)]">
        It needs macOS or Linux, Git, Python 3, and the agent you pick, signed in there.
      </p>
      {all.map((host, i) => {
        const { os, role, online, unmet } = facts[i];
        const is = host.name === current;
        const about = [host.address && [host.user, host.address].filter(Boolean).join("@"), is && unlisted && "Not in ~/.ssh/config", os, role].filter(Boolean);
        return (
          <button
            key={host.name}
            type="button"
            role="menuitemradio"
            aria-checked={is}
            disabled={busy}
            data-environment-host={host.name}
            data-host-online={online ?? "unknown"}
            className="nb-menu-row"
            onClick={() => onChoose(host.name)}
          >
            <Server className="size-4 shrink-0 text-[var(--fg-muted)]" />
            <span className="min-w-0 flex-1">
              <span className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg)]">{host.name}</span>
                {online !== null && (
                  <span className={`inline-flex shrink-0 items-center gap-1 text-[10.5px] ${online ? "text-[var(--success)]" : "text-[var(--fg-muted)]"}`}>
                    <span aria-hidden className={`size-1.5 rounded-full ${online ? "bg-[var(--success)]" : "border border-[var(--fg-muted)]"}`} />
                    {online ? "Online" : "Offline"}
                  </span>
                )}
              </span>
              {about.length > 0 && <span className="line-clamp-2 break-words text-[11px] text-[var(--fg-muted)]">{about.join(" · ")}</span>}
              {unmet.map((what) => (
                <span key={what} data-host-unmet="true" className="mt-0.5 flex items-start gap-1.5 text-[11px] text-[var(--warning)]">
                  <AlertTriangle className="mt-0.5 size-3 shrink-0" />
                  {what}
                </span>
              ))}
            </span>
            {is && <Check className="size-3.5 shrink-0 text-[var(--accent)]" />}
          </button>
        );
      })}
      {known && facts.some(({ online }) => online === null) && (
        <p data-host-unknown="true" className="px-2.5 pt-1 pb-1.5 text-[11px] text-[var(--fg-subtle)]">
          Only computers on Tailscale show whether they are online.
        </p>
      )}
    </>
  );
}
