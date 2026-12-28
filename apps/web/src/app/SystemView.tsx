import { Suspense } from "react";
import { CloudUpload, Database } from "lucide-react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { BoatPanel, HarnessPanel } from "./panels";

/** Harness, cloud machines and training data. */
export function SystemView({ notify, openSettingsTab, sys, activeState, syncingDrive, handleSyncDrive }: {
  notify: (msg: string, opts?: { tone?: import("../components/Notices").Toast["tone"]; actionLabel?: string; onAction?: () => void; durationMs?: number; }) => void;
  openSettingsTab: (tab?: import("../components/SettingsModal").SettingsSection, thread?: import("../types").Thread, setting?: string) => void;
  sys: import("../types").SystemStatusPayload | null;
  activeState: import("../types").ProjectStatePayload;
  syncingDrive: boolean;
  handleSyncDrive: () => Promise<void>;
}) {
  return (
    <ErrorBoundary scope="panel" label="System" resetKey={activeState.project.id}>
    <Suspense fallback={null}>
      <HarnessPanel
        projectId={activeState.project.id}
        sys={sys}
        onOpenConnectors={() => openSettingsTab("connectors")}
        onOpenImporter={() => openSettingsTab("import")}
        onNotify={notify}
      />
      {sys && (sys.boat_configured || sys.training.upload_enabled) && (
      <details className="group overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)]/75">
        <summary className="flex cursor-pointer list-none items-center justify-between px-3.5 py-2.5 text-[12px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]/50">
          <span className="inline-flex items-center gap-2">
            <Database className="h-3.5 w-3.5 text-[var(--fg-muted)]" />
            {sys.training.upload_enabled ? "Cloud machines and training data" : "Cloud machines"}
          </span>
          <span className="tabular-nums text-[10.5px] font-normal text-[var(--fg-subtle)]">
            {sys.training.upload_enabled ? `${sys.training.synced_records}/${sys.training.total_records}` : ""}
          </span>
        </summary>
        <div className="space-y-3 border-t border-[var(--border)]/50 p-3">
          {sys.boat_configured && <BoatPanel onNotify={notify} />}
          {sys.training.upload_enabled && (
            <div className="flex items-center justify-between gap-2 rounded-xl bg-[var(--bg)]/45 px-3 py-2">
              <span className="text-[11px] text-[var(--fg-muted)]">
                Training data · {sys.training.synced_records} of {sys.training.total_records} turns copied to Drive
              </span>
              <button
                type="button"
                onClick={() => void handleSyncDrive()}
                disabled={syncingDrive}
                className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent-fg)] hover:opacity-90 disabled:opacity-40"
              >
                <CloudUpload className="h-3 w-3" />
                {syncingDrive ? "Copying…" : "Copy now"}
              </button>
            </div>
          )}
        </div>
      </details>
      )}
    </Suspense>
    </ErrorBoundary>
  );
}
