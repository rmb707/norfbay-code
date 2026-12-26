import { useEffect, useState } from "react";
import { RefreshCw, Server, Square } from "lucide-react";
import { api, errorText } from "../api";
import type { BoatStatusPayload } from "../types";

export function BoatPanel({ onNotify }: { onNotify: (m: string) => void }) {
  const [boat, setBoat] = useState<BoatStatusPayload | null>(null);
  const [loading, setLoading] = useState(false);

  const refresh = async () => {
    setLoading(true);
    try {
      setBoat(await api.boatStatus());
    } catch (e) {
      onNotify(`Boat status unavailable: ${errorText(e)}`);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void refresh();
  }, []);

  const hosts = boat?.list?.hosts ?? [];
  const problem = boat?.error ?? boat?.list?.error;
  const lim = boat?.limits;

  return (
    <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] p-3">
      <div className="flex items-center justify-between">
        <span className="inline-flex items-center gap-1.5 tabular-nums text-[11px] text-[var(--fg-subtle)]">
          <Server className="h-3 w-3" /> Boat machines{boat && !problem ? ` (${hosts.length})` : ""}
        </span>
        <button
          onClick={() => void refresh()}
          disabled={loading}
          aria-label="Refresh Boat machines"
          title="Refresh Boat machines"
          className="rounded p-1 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        >
          <RefreshCw className={`h-3 w-3 ${loading ? "animate-spin" : ""}`} />
        </button>
      </div>

      {lim?.remainingHours != null && (
        <div className="tabular-nums text-[10px] text-[var(--fg-muted)]">
          {Math.round(lim.remainingHours)}h left · 24h burn {lim.usedLast24h?.toFixed(1) ?? "?"}h
        </div>
      )}

      {hosts.length === 0 ? (
        <div className="text-[11px] text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
          {problem ?? (boat ? "No machines are running." : loading ? "Loading…" : "Could not load the machines.")}
        </div>
      ) : (
        hosts.map((h) => (
          <div key={h.task} className="rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2 tabular-nums text-[10.5px]">
            <div className="flex items-center justify-between gap-1">
              <span className="font-medium text-[var(--fg)]">{h.task}</span>
              <span className="text-[var(--fg-subtle)]">{h.size}</span>
            </div>
            <div className="mt-0.5 text-[var(--fg-muted)]">
              {h.project} · {h.lanes} · idle {h.idle_minutes}m
            </div>
            <div className="mt-1.5 flex items-center justify-between">
              <span className="text-[10px] text-[var(--fg-subtle)]">{h.auto_stop_pt}</span>
              <button
                onClick={async () => {
                  try {
                    await api.boatStop(h.task);
                    onNotify(`Stopped Boat host ${h.task}`);
                    await refresh();
                  } catch (e) {
                    onNotify(`Boat stop failed: ${errorText(e)}`);
                  }
                }}
                className="inline-flex items-center gap-1 rounded-md border border-[var(--border-strong)] px-2 py-0.5 text-[10px] text-[var(--danger)] hover:bg-[var(--surface-hover)]"
              >
                <Square className="h-2.5 w-2.5" /> Stop
              </button>
            </div>
          </div>
        ))
      )}
    </div>
  );
}
