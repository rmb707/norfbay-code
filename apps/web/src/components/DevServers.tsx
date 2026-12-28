import { useCallback, useEffect, useRef, useState } from "react";
import { ExternalLink, Globe, Loader2, RefreshCw, Square } from "lucide-react";
import { api, errorText } from "../api";
import type { DevServer } from "../types";
import { CopyButton } from "./CopyButton";
import { Tooltip } from "./Tooltip";

const LOOK_AGAIN_MS = 5_000;
/** The servers listen on the computer NB Code runs on. Their 127.0.0.1 leads nowhere on a phone. */
const ON_THIS_COMPUTER = /^(localhost|127\.0\.0\.1|\[::1\])$/.test(window.location.hostname);

const ACTION =
  "inline-flex h-6 items-center justify-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--glass-pill)] px-1.5 text-[11px] text-[var(--fg-muted)] transition hover:border-[var(--border-strong)] hover:bg-[var(--surface-active)] hover:text-[var(--fg)] touch:h-11 touch:min-w-11";

/** The dev servers on this computer, looked up while `watch` is on. Null until the first answer. */
export function useDevServers(projectId: string, worktreePath: string | null | undefined, watch: boolean) {
  const [servers, setServers] = useState<DevServer[] | null>(null);
  const [error, setError] = useState("");
  const asked = useRef(0);

  const look = useCallback(async () => {
    const mine = ++asked.current;
    try {
      const answer = await api.devServers(projectId, worktreePath);
      if (mine !== asked.current) return;
      setServers(answer.servers);
      setError("");
    } catch (err) {
      if (mine === asked.current) setError(errorText(err));
    }
  }, [projectId, worktreePath]);

  useEffect(() => {
    if (!watch) return;
    void look();
    const timer = window.setInterval(() => void look(), LOOK_AGAIN_MS);
    return () => window.clearInterval(timer);
  }, [watch, look]);

  return { servers, error, look };
}

export function DevServerList({
  projectId,
  servers,
  error,
  look,
  onOpenInBrowser,
  onNotify,
}: ReturnType<typeof useDevServers> & {
  projectId: string;
  onOpenInBrowser: (url: string) => void;
  onNotify: (msg: string, opts?: { tone?: "danger" }) => void;
}) {
  const [looking, setLooking] = useState(false);
  const [stopAsked, setStopAsked] = useState<number | null>(null);
  const [stopping, setStopping] = useState<number[]>([]);

  const stop = async (server: DevServer) => {
    setStopAsked(null);
    setStopping((pids) => [...pids, server.pid]);
    try {
      await api.stopDevServer(projectId, server.pid);
      onNotify(`Stopped ${server.process} on port ${server.port}`);
    } catch (err) {
      onNotify(`Could not stop ${server.process}: ${errorText(err)}`, { tone: "danger" });
    }
    await look();
    setStopping((pids) => pids.filter((pid) => pid !== server.pid));
  };

  return (
    <>
      <div className="flex items-center justify-between gap-2 py-1.5 pl-3 pr-1.5">
        <h2 className="text-[12.5px] font-semibold">Dev servers</h2>
        <Tooltip label="Look again" side="bottom">
          <button
            type="button"
            disabled={looking}
            onClick={async () => {
              setLooking(true);
              await look();
              setLooking(false);
            }}
            className="nb-tool-btn"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${looking ? "animate-spin" : ""}`} />
          </button>
        </Tooltip>
      </div>
      {error && (
        <p role="status" className="break-words px-3 pb-2 text-[var(--warning)]">
          {servers ? "This list may be out of date. " : ""}
          {error}
        </p>
      )}
      {!servers ? (
        !error && <p role="status" className="px-3 pb-5 pt-3 text-center text-[var(--fg-muted)]">Looking…</p>
      ) : servers.length === 0 ? (
        <p className="px-3 pb-5 pt-3 text-center text-[var(--fg-muted)]">None are running on this computer.</p>
      ) : (
        <ul className="max-h-[min(60dvh,380px)] overflow-y-auto">
          {servers.map((server) => (
            <li key={`${server.pid}:${server.port}`} data-dev-server-item={server.port} className="rounded-lg px-3 py-2.5 hover:bg-[var(--surface-hover)]">
              <div className="flex items-center gap-1.5">
                <span className="text-[13px] font-semibold tabular-nums">:{server.port}</span>
                <span className="truncate text-[var(--fg-muted)]">{server.process}</span>
                {server.matches_project && (
                  <span className="shrink-0 rounded-full bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)]">
                    This project
                  </span>
                )}
                <span title={`Process ${server.pid}`} className="ml-auto shrink-0 text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                  {server.uptime}
                </span>
              </div>
              <p title={server.command} className="mt-0.5 truncate font-mono text-[10.5px] text-[var(--fg-muted)]">
                {server.command}
              </p>
              {server.cwd && (
                <p title={server.cwd} className="truncate font-mono text-[10.5px] text-[var(--fg-subtle)]">
                  {server.cwd.replace(/^\/(Users|home)\/[^/]+/, "~")}
                </p>
              )}
              <div className="mt-2 flex items-center gap-1.5">
                <button
                  type="button"
                  data-dev-server-open-browser={server.port}
                  aria-label={`Open ${server.url} in the side panel`}
                  onClick={() => onOpenInBrowser(server.url)}
                  className={`${ACTION} px-2 font-medium`}
                >
                  <Globe className="h-3 w-3 shrink-0" />
                  Browser
                </button>
                {ON_THIS_COMPUTER && (
                  <Tooltip label="Open in your own browser" hint={server.url} side="top">
                    <a
                      href={server.url}
                      target="_blank"
                      rel="noreferrer"
                      data-dev-server-open-external={server.port}
                      aria-label={`Open ${server.url} in your own browser`}
                      className={ACTION}
                    >
                      <ExternalLink className="h-3 w-3 shrink-0" />
                    </a>
                  </Tooltip>
                )}
                <CopyButton text={server.url} label={`Copy ${server.url}`} iconOnly data-dev-server-copy={String(server.port)} className={ACTION} />
                {server.matches_project && <Tooltip label={`Ends ${server.process}`} hint="You start it again yourself" tone="danger" side="top">
                  <button
                    type="button"
                    data-dev-server-stop={server.pid}
                    aria-label={`${stopAsked === server.pid ? "Stop now?" : "Stop"} ${server.process} on port ${server.port}`}
                    disabled={stopping.includes(server.pid)}
                    onClick={() => (stopAsked === server.pid ? void stop(server) : setStopAsked(server.pid))}
                    onBlur={() => setStopAsked(null)}
                    className={`ml-auto inline-flex h-6 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition disabled:opacity-50 touch:h-11 ${
                      stopAsked === server.pid
                        ? "border-[var(--danger)] bg-[var(--danger)] text-[var(--danger-fg)]"
                        : "border-[var(--border)] bg-[var(--glass-pill)] text-[var(--fg-muted)] hover:border-[var(--danger)]/40 hover:bg-[var(--danger)]/12 hover:text-[var(--danger)]"
                    }`}
                  >
                    {stopping.includes(server.pid) ? (
                      <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
                    ) : (
                      <Square className="h-2.5 w-2.5 shrink-0 fill-current" />
                    )}
                    {stopping.includes(server.pid) ? "Stopping…" : stopAsked === server.pid ? "Stop now?" : "Stop"}
                  </button>
                </Tooltip>}
              </div>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
