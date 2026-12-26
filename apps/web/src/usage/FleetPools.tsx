import { useCallback, useState } from "react";
import { errorText } from "../api";
import { Segmented, SettingsGroup } from "../components/SettingsRows";
import { fleetApi, type FleetPoolTarget, type FleetTargetPatch } from "./usage";
import { Problem, useFresh } from "./UsageSection";

const EFFORTS = ["low", "medium", "high", "xhigh"] as const;
const EFFORT_OPTIONS: ReadonlyArray<readonly [(typeof EFFORTS)[number], string]> = [
  ["low", "Low"],
  ["medium", "Medium"],
  ["high", "High"],
  ["xhigh", "Extra"],
];

/** Up to and including the cap: a pool capped at Medium can still think less, never more. */
const upTo = (cap: (typeof EFFORTS)[number]): string[] => EFFORTS.slice(0, EFFORTS.indexOf(cap) + 1) as unknown as string[];
const capOf = (levels?: string[]): (typeof EFFORTS)[number] =>
  [...EFFORTS].reverse().find((level) => levels?.includes(level)) ?? "xhigh";

function resets(iso?: string): string {
  if (!iso) return "";
  const at = new Date(iso);
  return `resets ${at.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" })} at ${at.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`;
}

/**
 * The subscriptions behind your own model router (`NB_FLEET_HARNESS_URL`), managed
 * where you see what is left of them. The router applies a change at once and saves
 * it. If that fails, it is said here and the shown value goes back to what it was.
 * Without a router this shows nothing.
 */
export function FleetPools({ onNotify }: { onNotify: (text: string) => void }) {
  const plane = useFresh(useCallback((signal: AbortSignal) => fleetApi.controlPlane(signal), []));
  if (plane.error && !plane.data) return <Problem text={plane.error} onRetry={plane.again} />;
  if (!plane.data) {
    return (
      <SettingsGroup title="Your model router">
        <div role="status" aria-label="Loading" className="h-24 animate-pulse bg-[var(--surface-elevated)]/50 motion-reduce:animate-none" />
      </SettingsGroup>
    );
  }
  if (plane.data.configured === false) return null;
  if (!plane.data.ok) {
    return (
      <SettingsGroup title="Your model router" hint={plane.data.error ?? "It is not running."}>
        <p className="px-3.5 py-4 text-[12px] text-[var(--fg-muted)]">Start your model router to manage its subscriptions here.</p>
      </SettingsGroup>
    );
  }
  const pools = [...(plane.data.tiers?.subscription ?? []), ...(plane.data.tiers?.remote ?? [])];
  return (
    <SettingsGroup
      title="Your model router"
      hint="What is left of each subscription, and how the router uses it. Changes apply at once and are saved."
    >
      {pools.length === 0 ? (
        <p className="px-3.5 py-4 text-[12px] text-[var(--fg-muted)]">Your model router has no subscriptions.</p>
      ) : (
        pools.map((pool) => <PoolRow key={pool.id} pool={pool} onAgain={plane.again} onNotify={onNotify} />)
      )}
    </SettingsGroup>
  );
}

function PoolRow({ pool, onAgain, onNotify }: { pool: FleetPoolTarget; onAgain: () => void; onNotify: (text: string) => void }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const apply = (patch: FleetTargetPatch, said: string) => {
    setBusy(true);
    setError("");
    fleetApi.controlTarget(pool.id, patch).then(
      () => {
        setBusy(false);
        onNotify(said);
        onAgain();
      },
      (e) => {
        setBusy(false);
        setError(`Not saved: ${errorText(e)}`);
        onAgain();
      },
    );
  };
  const left = pool.remainingPercent;
  const leftWords =
    left == null
      ? "Doesn't say how much is left"
      : `${Math.round(left)}% left${pool.quotaResetAt ? ` · ${resets(pool.quotaResetAt)}` : ""}`;
  return (
    <div data-fleet-pool={pool.id} className="px-3.5 py-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-36 flex-1">
          <div className="text-[12.5px] text-[var(--fg)]">{pool.name ?? pool.model}</div>
          <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">
            {pool.enabled ? leftWords : "Switched off, so the router skips it"}
            {pool.usagePool ? ` · ${pool.usagePool}` : ""}
          </div>
        </div>
        <Segmented
          label={`${pool.id} on or off`}
          value={pool.enabled ? "on" : "off"}
          onChange={(what) => apply({ enabled: what === "on" }, what === "on" ? "Pool on" : "Pool off")}
          options={[["on", "On"], ["off", "Off"]]}
        />
      </div>
      <div className="mt-2.5 flex flex-wrap items-end gap-x-4 gap-y-2 text-[11px] text-[var(--fg-muted)]">
        <NumberField
          label="Priority"
          hint="lower goes first"
          value={pool.priority}
          disabled={busy}
          onCommit={(priority) => apply({ priority }, "Priority saved")}
        />
        <NumberField
          label="At once"
          hint="how many together"
          value={pool.slots}
          disabled={busy}
          min={1}
          onCommit={(slots) => apply({ slots }, "Saved")}
        />
        <NumberField
          label="Keep at least"
          hint="% in reserve"
          value={pool.minRemainingPercent ?? 0}
          disabled={busy}
          min={0}
          max={100}
          onCommit={(minRemainingPercent) => apply({ minRemainingPercent }, "Reserve saved")}
        />
        <label className="flex flex-col gap-1">
          <span className="text-[var(--fg-subtle)]">Most thought allowed</span>
          <Segmented
            label={`${pool.id} most thought allowed`}
            value={capOf(pool.effortLevels)}
            onChange={(cap) => apply({ effortLevels: upTo(cap) }, "Limit saved")}
            options={EFFORT_OPTIONS}
          />
        </label>
      </div>
      {error && <p role="alert" className="mt-2 text-[11.5px] text-[var(--danger)]">{error}</p>}
    </div>
  );
}

function NumberField({ label, hint, value, onCommit, disabled = false, min, max }: {
  label: string;
  hint: string;
  value: number;
  onCommit: (next: number) => void;
  disabled?: boolean;
  min?: number;
  max?: number;
}) {
  const [text, setText] = useState<string | null>(null);
  const commit = () => {
    if (text === null) return;
    setText(null);
    const next = Number(text);
    if (!text.trim() || !Number.isFinite(next) || next === value) return;
    if (min !== undefined && next < min) return;
    if (max !== undefined && next > max) return;
    onCommit(Math.round(next));
  };
  return (
    <label className="flex flex-col gap-1">
      <span className="text-[var(--fg-subtle)]">{label} · {hint}</span>
      <input
        inputMode="numeric"
        aria-label={label}
        disabled={disabled}
        value={text ?? String(value)}
        onChange={(e) => setText(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => e.key === "Enter" && commit()}
        className="h-8 touch:h-11 w-20 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2 tabular-nums text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)] disabled:opacity-40"
      />
    </label>
  );
}
