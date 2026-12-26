import { ExternalLink, KeyRound, Plus } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { api } from "../api";
import type { CatalogServer } from "../types";
import { ConnectorIcon } from "./ConnectorIcons";
import { Tooltip } from "./Tooltip";

const button = "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg px-2.5 text-xs font-medium touch:h-11 motion-safe:transition-transform motion-safe:active:scale-[0.98] disabled:opacity-50";
const plain = `${button} border border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]`;

/** Connectors the user doesn't have yet, to add with one click. `have` changes when theirs do. */
export function ConnectorCatalog({ have, shows, busy, onAdd }: {
  have: string;
  shows: (server: CatalogServer) => boolean;
  busy: boolean;
  onAdd: (server: CatalogServer, env: Record<string, string>) => void;
}) {
  const [servers, setServers] = useState<CatalogServer[]>([]);
  const [asking, setAsking] = useState<string | null>(null);
  useEffect(() => {
    let here = true;
    // Custom connectors work without the list.
    api.connectorCatalog().then((all) => here && setServers(all.servers), () => {});
    return () => {
      here = false;
    };
  }, [have]);

  const rows = servers.filter((server) => !server.installed && shows(server));
  if (rows.length === 0) return null;
  return (
    <div data-connector-catalog="true">
      <h3 className="px-1 pb-1.5 pt-1 text-xs font-medium tabular-nums text-[var(--fg-muted)]">Add · {rows.length}</h3>
      <ul className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
        {rows.map((server) => (
          <li key={server.id} data-catalog-server={server.id}>
            <div className="flex items-center gap-3 px-3 py-2.5">
              <ConnectorIcon name={server.id} displayName={server.name} />
              <span className="min-w-0 flex-1">
                <span className="block truncate text-[13px] font-medium">{server.name}</span>
                <span className="block text-[11.5px] leading-[1.4] text-[var(--fg-muted)]">{server.description}</span>
                <code className="mt-0.5 block select-text break-words text-[11px] leading-[1.4] text-[var(--fg-muted)]">
                  {server.url ?? [server.command, ...server.args].join(" ")}
                </code>
              </span>
              <Tooltip label="About it">
                <a href={server.docs_url} target="_blank" rel="noreferrer" aria-label={`About ${server.name}`} className="nb-tool-btn">
                  <ExternalLink className="h-3.5 w-3.5" />
                </a>
              </Tooltip>
              <button
                type="button"
                disabled={busy}
                aria-label={`Add ${server.name}`}
                aria-expanded={server.required_env_vars.length > 0 ? asking === server.id : undefined}
                data-catalog-add={server.id}
                onClick={() => (server.required_env_vars.length > 0 ? setAsking(asking === server.id ? null : server.id) : onAdd(server, {}))}
                className={plain}
              >
                <Plus size={14} />Add
              </button>
            </div>
            {asking === server.id && <Needs server={server} busy={busy} onAdd={onAdd} />}
          </li>
        ))}
      </ul>
    </div>
  );
}

function Needs({ server, busy, onAdd }: { server: CatalogServer; busy: boolean; onAdd: (server: CatalogServer, env: Record<string, string>) => void }) {
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    onAdd(server, Object.fromEntries(server.required_env_vars.map((name) => [name, String(data.get(name)).trim()])));
  };
  return (
    <form onSubmit={submit} className="nb-reveal flex flex-wrap items-end gap-2 border-t border-[var(--border)] bg-[var(--bg)]/40 p-3">
      {server.required_env_vars.map((name) => (
        <label key={name} className="min-w-0 flex-[1_1_14rem] space-y-1">
          <span className="flex items-center gap-1 font-mono text-[11px] text-[var(--fg-muted)]"><KeyRound size={11} />{name}</span>
          <input name={name} type="password" required autoFocus autoComplete="new-password"
            className="h-8 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs focus:border-[var(--accent)] touch:h-11" />
        </label>
      ))}
      <button disabled={busy} className={`${button} bg-[var(--accent)] text-[var(--accent-fg)] hover:opacity-90`}>Save and connect</button>
    </form>
  );
}
