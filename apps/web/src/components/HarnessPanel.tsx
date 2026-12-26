import { useEffect, useState } from "react";
import { ChevronDown, Lock, Monitor, Play, Plug, RefreshCw, ShieldCheck, Workflow } from "lucide-react";
import { api, errorText } from "../api";
import { keyed } from "../key";
import type {
  ClusterTarget,
  FleetControlPlaneEvent,
  FleetControlPlaneSnapshot,
  FleetControlPlaneTarget,
  FleetHarnessStatus,
  McpConnectorCard,
  SystemStatusPayload,
} from "../types";

function friendlyTargetName(t: FleetControlPlaneTarget): string {
  return t.name ?? t.model ?? t.id;
}

/** "media-research-script.json" reads as "Media research script". */
function workflowTitle(name: string): string {
  const words = name.replace(/\.json$/, "").replace(/[-_]+/g, " ").trim();
  return words.charAt(0).toUpperCase() + words.slice(1);
}

export function HarnessPanel({
  projectId,
  sys,
  onOpenConnectors,
  onOpenImporter,
  onNotify,
}: {
  projectId: string;
  sys: SystemStatusPayload | null;
  onOpenConnectors?: () => void;
  onOpenImporter?: () => void;
  onNotify: (msg: string) => void;
}) {
  const [fh, setFh] = useState<FleetHarnessStatus | null>(null);
  const [cp, setCp] = useState<FleetControlPlaneSnapshot | null>(null);
  const [cpLive, setCpLive] = useState(false);
  const [lastEvent, setLastEvent] = useState<FleetControlPlaneEvent | null>(null);
  const [connectors, setConnectors] = useState<McpConnectorCard[]>([]);
  const [loading, setLoading] = useState(false);
  const [runningWf, setRunningWf] = useState<string | null>(null);
  const [wfOut, setWfOut] = useState<string | null>(null);
  const [wfTask, setWfTask] = useState("");
  const [computersOpen, setComputersOpen] = useState(false);
  // Whether a computer answers is known only after asking it, which happens when the list is opened.
  const [checked, setChecked] = useState<ClusterTarget[] | null>(null);

  const load = async () => {
    setLoading(true);
    try {
      const [h, m, c] = await Promise.all([
        api.fleetHarnessStatus(),
        api.mcpList(),
        api.fleetControlPlane().catch(() => ({ ok: false, offline: true } as FleetControlPlaneSnapshot)),
      ]);
      setFh(h);
      setCp(c);
      setConnectors(
        m.connectors?.length
          ? m.connectors
          : m.servers.map((server) => ({
              ...server,
              id: server.name.toLowerCase(),
              display_name: server.name,
              category: "",
              description: "",
              keychain_connected: false,
              status: server.enabled ? "connected" : "disabled",
              cached_tool_count: 0,
              cached_tools: [],
            })),
      );
    } catch (e) {
      onNotify(`System refresh error: ${errorText(e)}`);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load();
    const es = new EventSource(keyed("/api/fleet-harness/events"));
    const onMsg = (eventType: string, raw: string) => {
      try {
        const parsed = JSON.parse(raw) as FleetControlPlaneEvent;
        const item: FleetControlPlaneEvent = {
          type: parsed.type || eventType,
          at: parsed.at || new Date().toISOString(),
          data: parsed.data,
        };
        if (item.type === "offline") {
          setCpLive(false);
          return;
        }
        setCpLive(true);
        if (item.type !== "hello") setLastEvent(item);
        if (["route", "cooldown", "usage", "persistent"].includes(item.type)) {
          void api.fleetControlPlane().then(setCp).catch(() => {});
        }
      } catch {
        // Ignore malformed SSE heartbeats.
      }
    };
    for (const ev of ["hello", "route", "cooldown", "usage", "persistent", "offline"]) {
      es.addEventListener(ev, (e) => onMsg(ev, (e as MessageEvent<string>).data));
    }
    es.onerror = () => setCpLive(false);
    return () => es.close();
  }, []);

  const runWorkflow = async (file: string, dryRun: boolean) => {
    setRunningWf(file);
    setWfOut(null);
    try {
      const res = await api.runFleetWorkflow({
        workflow: file,
        project_id: projectId,
        task: wfTask.trim() || undefined,
        dry_run: dryRun,
      });
      setWfOut(res.stdout || res.stderr || `exit ${res.exit_code}`);
      onNotify(res.ok ? `Workflow ${file} finished` : `Workflow ${file} failed`);
      void load();
    } catch (e) {
      onNotify(errorText(e));
    } finally {
      setRunningWf(null);
    }
  };

  const quotaByModel = new Map<string, number>();
  for (const opt of cp?.frontierOptions ?? []) {
    if (typeof opt.remainingPercent === "number") {
      if (opt.id) quotaByModel.set(opt.id.toLowerCase(), opt.remainingPercent);
      if (opt.model) quotaByModel.set(opt.model.toLowerCase(), opt.remainingPercent);
    }
  }

  const renderGroup = (
    title: string,
    subtitle: string,
    targets: FleetControlPlaneTarget[] | undefined,
    showLock = false,
  ) => {
    const enabled = (targets ?? []).filter((t) => t.enabled);
    if (enabled.length === 0) return null;
    return (
      <div className="space-y-1">
        <div className="flex items-baseline justify-between gap-2 px-1">
          <span className="text-[11.5px] font-medium text-[var(--fg)]">{title}</span>
          <span className="truncate text-[10.5px] text-[var(--fg-subtle)]">{subtitle}</span>
        </div>
        <div className="divide-y divide-[var(--border)]/50 overflow-hidden rounded-xl border border-[var(--border)]/70 bg-[var(--bg)]/40">
          {enabled.map((t) => {
            const cdSec =
              t.cooldownRemainingMs && t.cooldownRemainingMs > 0
                ? Math.ceil(t.cooldownRemainingMs / 1000)
                : 0;
            const quotaPct =
              t.kind === "subscription"
                ? quotaByModel.get(t.model.toLowerCase()) ??
                  quotaByModel.get(t.id.split("-")[0]?.toLowerCase() ?? "")
                : undefined;
            return (
              <div
                key={t.id}
                className="flex items-center justify-between gap-2 px-3 py-2 text-[11.5px]"
              >
                <div className="flex min-w-0 items-center gap-2">
                  <span
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                      cdSec > 0
                        ? "bg-[var(--warning)]"
                        : t.healthy
                          ? "bg-[var(--success)]"
                          : "bg-[var(--danger)]"
                    }`}
                  />
                  <span className="truncate text-[var(--fg)]">{friendlyTargetName(t)}</span>
                  {showLock && <Lock className="h-3 w-3 shrink-0 text-[var(--success)]/80" />}
                </div>
                <div className="flex shrink-0 items-center gap-2 text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                  {cdSec > 0 && <span className="text-[var(--warning)]">retry {cdSec}s</span>}
                  {typeof quotaPct === "number" && (
                    <span className={quotaPct <= 10 ? "text-[var(--danger)]" : "text-[var(--fg-muted)]"}>
                      {quotaPct}%
                    </span>
                  )}
                  {typeof t.ewmaLatencyMs === "number" && (
                    <span>{(t.ewmaLatencyMs / 1000).toFixed(1)}s</span>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    );
  };

  const enabledConnectors = connectors.filter((m) => m.enabled).length;
  const computers = (checked ?? sys?.computer_targets ?? []).filter((c) => c.id !== "mac");

  const toggleComputers = async () => {
    setComputersOpen(!computersOpen);
    if (computersOpen) return;
    setChecked(null);
    try {
      setChecked((await api.computerTargets(true)).targets);
    } catch (e) {
      setComputersOpen(false);
      onNotify(`Could not check your computers: ${errorText(e)}`);
    }
  };

  return (
    <div className="space-y-4 text-xs">
      {/* The user's own model router. Without one there is nothing to show. */}
      {cp && cp.configured !== false && (
      <section data-control-plane-card="true" className="space-y-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75 p-3.5">
        <div className="flex items-center justify-between gap-2">
          <div>
            <h3 className="text-[13px] font-semibold tracking-[-0.015em] text-[var(--fg)]">
              Models
            </h3>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {cp.privacyInvariants?.trustedRouterConfidentialZdrLocked && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--success)]/12 px-2 py-0.5 text-[10px] font-medium text-[var(--success)]">
                <ShieldCheck className="h-3 w-3" />
                Private
              </span>
            )}
            <span
              className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium ${
                cpLive ? "bg-[var(--success)]/12 text-[var(--success)]" : "bg-[var(--surface-elevated)] text-[var(--fg-subtle)]"
              }`}
            >
              <span className={`h-1.5 w-1.5 rounded-full ${cpLive ? "bg-[var(--success)]" : "bg-[var(--fg-subtle)]"}`} />
              {cpLive ? "Live" : "Offline"}
            </span>
            <button
              type="button"
              onClick={() => void load()}
              aria-label="Refresh models"
              title="Refresh models"
              className="rounded-lg p-1 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
            </button>
          </div>
        </div>

        {cp.ok ? (
          <div className="space-y-3">
            {renderGroup("Local models", "Free, on your machines", cp.tiers?.local)}
            {renderGroup("Private cloud models", "Nothing is kept", cp.tiers?.remote, true)}
            {renderGroup("Through NB Harness", "Your subscriptions", cp.tiers?.subscription)}

            {lastEvent && (
              <div className="flex items-center justify-between gap-2 rounded-lg bg-[var(--bg)]/50 px-2.5 py-1.5 text-[10.5px] text-[var(--fg-subtle)]">
                <span className="font-medium text-[var(--accent)]">{lastEvent.type}</span>
                <span className="truncate tabular-nums">
                  {typeof lastEvent.data?.targetId === "string" ? lastEvent.data.targetId : lastEvent.at?.slice(11, 19)}
                </span>
              </div>
            )}
          </div>
        ) : (
          <p className="rounded-xl bg-[var(--bg)]/40 px-3 py-2 text-[11px] text-[var(--fg-subtle)]">
            {cp.offline
              ? "Your model router isn't answering. Check that it is running, then refresh."
              : `Your model router had a problem: ${cp.error ?? "no details"}`}
          </p>
        )}
      </section>
      )}

      {/* ACTIVE / LAST PERSISTENT JOB (single slim row, only when present) */}
      {(cp?.persistentJobs?.length ?? 0) > 0 && (
        <section className="rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75 px-3.5 py-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-medium text-[var(--fg-subtle)]">Long-running job</span>
            <span className="tabular-nums text-[10.5px] text-[var(--accent)]">
              {cp!.persistentJobs![0].status === "completed"
                ? "Finished"
                : `${cp!.persistentJobs![0].milestonesDone ?? 0} of ${cp!.persistentJobs![0].milestonesTotal ?? 0} steps`}
            </span>
          </div>
          <p className="mt-1 truncate text-[11.5px] text-[var(--fg)]">{cp!.persistentJobs![0].goal}</p>
        </section>
      )}

      {/* CONNECTORS — single calm row */}
      <section className="flex items-center justify-between gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75 px-3.5 py-2.5">
        <div className="flex items-center gap-2">
          <Plug className="h-3.5 w-3.5 text-[var(--accent)]" />
          <span className="text-[12px] font-medium text-[var(--fg)]">Connectors</span>
          <span className="text-[11px] text-[var(--fg-subtle)]">
            {connectors.length ? `${enabledConnectors} of ${connectors.length} enabled` : fh ? "None yet" : ""}
          </span>
        </div>
        <button
          type="button"
          onClick={() => (onOpenConnectors ?? onOpenImporter)?.()}
          className="rounded-lg px-2 py-1 text-[11px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
        >
          Manage
        </button>
      </section>

      {/* WORKFLOWS */}
      {fh && fh.workflows.length > 0 && (
        <section className="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75 p-3.5">
          <div className="flex items-center justify-between">
            <span className="inline-flex items-center gap-2 text-[12px] font-medium text-[var(--fg)]">
              <Workflow className="h-3.5 w-3.5 text-[var(--accent)]" />
              Workflows
            </span>
            <span className="text-[11px] text-[var(--fg-subtle)]">{fh.workflows.length}</span>
          </div>
          <input
            value={wfTask}
            onChange={(e) => setWfTask(e.target.value)}
            placeholder="What should it work on? (optional)"
            className="w-full rounded-lg border border-[var(--border)] bg-[var(--bg)]/60 px-2.5 py-1.5 text-[11.5px] text-[var(--fg)] placeholder-[var(--fg-subtle)] focus:outline-none"
          />
          <div className="divide-y divide-[var(--border)]/50 overflow-hidden rounded-xl border border-[var(--border)]/70 bg-[var(--bg)]/40">
            {fh.workflows.map((w) => (
              <div key={w.file} className="flex items-center justify-between gap-2 px-3 py-2">
                <div className="min-w-0">
                  <div className="truncate text-[11.5px] font-medium text-[var(--fg)]">
                    {workflowTitle(w.name || w.file)}
                  </div>
                  <div className="text-[10.5px] text-[var(--fg-subtle)]">{w.steps} step{w.steps === 1 ? "" : "s"}</div>
                </div>
                <button
                  type="button"
                  onClick={() => void runWorkflow(w.file, false)}
                  disabled={runningWf !== null}
                  className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:brightness-110 disabled:opacity-40"
                >
                  <Play className="h-2.5 w-2.5" />
                  {runningWf === w.file ? "Running…" : "Run"}
                </button>
              </div>
            ))}
          </div>
          {wfOut && (
            <pre className="max-h-40 overflow-y-auto whitespace-pre-wrap rounded-xl bg-[var(--code-bg)] p-2.5 font-mono text-[10px] text-[var(--fg-muted)]">
              {wfOut}
            </pre>
          )}
        </section>
      )}

      {/* COMPUTERS — collapsed by default so System stays serene */}
      {computers.length > 0 && (
        <section className="overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75">
          <button
            type="button"
            aria-expanded={computersOpen}
            onClick={() => void toggleComputers()}
            className="flex w-full items-center justify-between px-3.5 py-2.5 text-left hover:bg-[var(--surface-hover)]/50"
          >
            <span className="inline-flex items-center gap-2 text-[12px] font-medium text-[var(--fg)]">
              <Monitor className="h-3.5 w-3.5 text-[var(--fg-muted)]" />
              Computers
              <span className="text-[11px] font-normal tabular-nums text-[var(--fg-subtle)]">
                {checked ? `${computers.filter((c) => c.available).length} of ${computers.length} online` : computers.length}
              </span>
            </span>
            <ChevronDown className={`h-3.5 w-3.5 text-[var(--fg-subtle)] transition ${computersOpen ? "rotate-180" : ""}`} />
          </button>
          {computersOpen && (
            <div className="divide-y divide-[var(--border)]/50 border-t border-[var(--border)]/50">
              {computers.map((t) => (
                <div key={t.id} className="flex items-center justify-between px-3.5 py-2 text-[11.5px]">
                  <span className="inline-flex items-center gap-2 text-[var(--fg)]">
                    <span className={`h-1.5 w-1.5 rounded-full ${checked && t.available ? "bg-[var(--success)]" : "bg-[var(--fg-subtle)]"}`} />
                    {t.label}
                  </span>
                  <span className="text-[10px] text-[var(--fg-subtle)]">
                    {!checked ? "Checking…" : t.available ? "Online" : "Offline"}
                  </span>
                </div>
              ))}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
