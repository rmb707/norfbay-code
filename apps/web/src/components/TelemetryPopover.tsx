import { useEffect, useMemo, useState, type ReactNode } from "react";
import { AlertTriangle, ArrowRight, ChevronRight, CloudUpload, Laptop, Monitor, X } from "lucide-react";
import { api } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { wantPlansAndLimits } from "../deepLinks";
import type { SystemStatusPayload } from "../types";
import { Tooltip } from "./Tooltip";
import { clamp, money, percent } from "../usage/format";
import { Meter, TONE, type Tone } from "../usage/Meter";
import { backOf, humanReason, leftOf, mainWindow, Pill, planName, RefreshButton, spentText, stateOf } from "../usage/PlanSummaryRow";
import { countedText, totalOf } from "../usage/total";
import type { Plan, PlanAccount, PlanWindow } from "../usage/usage";
import { asOf, usePlans } from "../usage/usePlans";

type TailscaleStatus = Awaited<ReturnType<typeof api.tailscaleStatus>>;
type Scope = "all" | "plans" | "infra";

const LINK =
  "rounded-md px-2 py-1 text-[11.5px] font-medium text-[var(--accent)] transition-colors hover:bg-[var(--accent-soft)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent)]/60";
const ICON =
  "inline-flex items-center justify-center rounded-md p-1 text-[var(--fg-muted)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent)]/60";

const whole = (n: number) => Math.round(n).toLocaleString();

/** Compact local timestamp: "2:59 PM" when today, else "Sat 1:59 PM" or "Dec 31". */
function shortWhen(iso: string | null | undefined): string {
  if (!iso) return "";
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return "";
  const now = new Date();
  const sameDay = at.toDateString() === now.toDateString();
  const time = at.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (sameDay) return time;
  const daysAway = (at.getTime() - now.getTime()) / 86_400_000;
  if (daysAway > 0 && daysAway < 6) {
    return `${at.toLocaleDateString(undefined, { weekday: "short" })} ${time}`;
  }
  return at.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** Short chip label for secondary windows: "Weekly (Fable)" -> "Fable", "5-hour (Gemini)" -> "5h". */
function shortWindowTag(window: PlanWindow): string {
  if (window.id === "gemini-5h") return "5h";
  if (window.id === "3p-weekly") return "3P wk";
  if (window.id === "3p-5h") return "3P 5h";
  const match = /\(([^)]+)\)/.exec(window.label);
  if (match) return match[1];
  return window.label.replace(/^5-hour$/i, "5h").replace(/^Weekly$/i, "Wk");
}

function StatusDot({ tone }: { tone: Tone }) {
  return <span aria-hidden className="h-1.5 w-1.5 shrink-0 rounded-full" style={{ background: TONE[tone] }} />;
}

function planTone(plan: Plan, left: number | null): Tone {
  const state = stateOf(plan);
  if (state.tone === "bad" || state.tone === "warn" || state.tone === "quiet") return state.tone;
  if (plan.balance?.low) return "warn";
  if (plan.hours?.used_percent != null && plan.hours.used_percent >= 85) return "warn";
  if (left != null) {
    if (left <= 0) return "bad";
    if (left <= 15) return "warn";
  }
  // That one of several is used fast says nothing about all of them.
  const main = totalOf(plan.subscriptions) ? undefined : mainWindow(plan.subscriptions.find((one) => one.on)?.windows ?? plan.windows);
  if (main?.runs_out_at) return "warn";
  return "good";
}

function planCaption(plan: Plan): { text: string; warn?: boolean } | null {
  if (plan.error) return { text: humanReason(plan.error), warn: true };
  if (plan.local) {
    const names = plan.local.nodes
      .filter((n) => n.ok)
      .map((n) => n.name.split(" (")[0].split(" —")[0])
      .slice(0, 2);
    return { text: names.length > 0 ? names.join(" · ") : "No computer answers" };
  }
  if (plan.hours) {
    const parts = [
      plan.hours.total != null && `${whole(plan.hours.left ?? 0)} / ${whole(plan.hours.total)} h`,
      plan.hours.active_count != null && `${plan.hours.active_count} active`,
      plan.hours.resets_at && `Resets ${shortWhen(plan.hours.resets_at)}`,
    ].filter(Boolean);
    return parts.length ? { text: parts.join(" · ") } : null;
  }
  if (plan.spent) {
    const { limit, currency, counted_here, no_limit, when } = plan.spent;
    const more = counted_here ? ", NB Code's own count" : limit != null ? `, of ${money(limit, currency)}` : no_limit ? ", no limit set" : "";
    return { text: when[0].toUpperCase() + when.slice(1) + more, warn: plan.balance?.low };
  }
  if (plan.balance) {
    return plan.balance.remaining_usd == null
      ? { text: "Balance not reported" }
      : plan.balance.low
        ? { text: "Low balance", warn: true }
        : { text: "Prepaid balance" };
  }
  if (plan.note && plan.windows.length === 0 && plan.subscriptions.length === 0) {
    return { text: plan.note };
  }
  if (plan.status === "not_reported") return { text: "Quota not reported" };

  if (plan.subscriptions.length > 0) {
    const active = plan.subscriptions.find((one) => one.on && one.windows.length > 0);
    const best = active ? mainWindow(active.windows) : undefined;
    const soonestBack = plan.subscriptions
      .flatMap((one) => one.resets_at ?? backOf(one.windows) ?? [])
      .sort()[0];
    const issues = plan.subscriptions.filter((one) => one.error && one.windows.length === 0).length;
    const limited = issues > 0 ? [`${issues} rate-limited`] : [];
    const total = totalOf(plan.subscriptions);
    if (total) {
      const back = total.back ?? soonestBack;
      const reset = total.used_up ? back && `Back ${shortWhen(back)}` : total.next_reset && `Next reset ${shortWhen(total.next_reset)}`;
      return { text: [`Total of ${countedText(total)}`, reset, ...limited].filter(Boolean).join(" · ") };
    }
    const parts: string[] = [];
    if (best?.runs_out_at && best.left_percent > 0) {
      parts.push(`Runs out ${shortWhen(best.runs_out_at)}`);
      if (best.resets_at) parts.push(`Resets ${shortWhen(best.resets_at)}`);
      return { text: parts.join(" · "), warn: true };
    }
    if (plan.status === "exhausted" && soonestBack) {
      parts.push(`Back ${shortWhen(soonestBack)}`);
    } else if (best?.resets_at) {
      parts.push(`Resets ${shortWhen(best.resets_at)}`);
    } else if (soonestBack) {
      parts.push(`Back ${shortWhen(soonestBack)}`);
    }
    parts.push(...limited);
    return parts.length ? { text: parts.join(" · ") } : null;
  }

  const main = mainWindow(plan.windows);
  if (!main) return null;
  const extras = plan.windows
    .filter((w) => w !== main)
    .slice(0, 2)
    .map((w) => `${shortWindowTag(w)} ${Math.round(w.left_percent)}%`);
  extras.push(...(plan.missing ?? []).map((name) => `${name} unknown`));
  if (main.left_percent <= 0) {
    const back = backOf(plan.windows);
    const parts = [back ? `Back ${shortWhen(back)}` : "Used up", ...extras];
    return { text: parts.join(" · ") };
  }
  if (main.runs_out_at) {
    return { text: `Runs out ${shortWhen(main.runs_out_at)}${main.resets_at ? ` · Resets ${shortWhen(main.resets_at)}` : ""}`, warn: true };
  }
  const parts = [...extras, main.resets_at && `Resets ${shortWhen(main.resets_at)}`].filter(Boolean);
  return parts.length ? { text: parts.join(" · ") } : null;
}

function AccountRow({ one }: { one: PlanAccount }) {
  const main = mainWindow(one.windows);
  const secondary = one.windows.filter((w) => w !== main);
  const left = main ? Math.round(main.left_percent) : null;
  const spentBack = one.resets_at ?? backOf(one.windows);
  // A used-up short limit holds all of it up until then, however much of the week is left.
  const held = one.on && left != null && left > 0 && one.windows.some((w) => !w.model && w.left_percent <= 0);
  const heldBack = held && backOf(one.windows);
  const tone: Tone = !one.on
    ? "quiet"
    : one.error && left == null
      ? "warn"
      : left == null
        ? "quiet"
        : left <= 0 || held
          ? "bad"
          : left <= 15 || main?.runs_out_at || one.stale
            ? "warn"
            : "good";

  const detail = !one.on
    ? `Auto-paused${one.disabled_reason ? ` (${humanReason(one.disabled_reason)})` : ""}${spentBack ? ` · Back ${shortWhen(spentBack)}` : ""}`
    : left == null
      ? one.error
        ? humanReason(one.error)
        : "No usage data yet"
      : left <= 0
        ? spentBack
          ? `Back ${shortWhen(spentBack)}`
          : "Used up"
        : held
          ? heldBack ? `Waits for a short limit, back ${shortWhen(heldBack)}` : "Waits for a short limit"
        : main?.runs_out_at
          ? `Runs out ${shortWhen(main.runs_out_at)} · Resets ${shortWhen(main.resets_at)}`
          : main?.resets_at
            ? `Resets ${shortWhen(main.resets_at)}`
            : "";

  return (
    <li data-subscription={one.name} className="py-2 first:pt-1.5 last:pb-1.5">
      <div className="flex items-center gap-2">
        <StatusDot tone={tone} />
        <span className={`min-w-0 flex-1 truncate text-[11.5px] ${one.on ? "text-[var(--fg)]" : "text-[var(--fg-muted)]"}`}>
          {one.name}
        </span>
        {!one.on && <Pill word="Paused" tone="quiet" />}
        {one.on && one.stale && <Pill word="Cached" tone="warn" />}
        {one.on && !one.stale && one.error && left == null && <Pill word="Limited" tone="warn" />}
        {left != null && (
          <span className="w-12 shrink-0">
            <Meter parts={[{ width: clamp(left), color: TONE[tone] }]} />
          </span>
        )}
        <span className="w-8 shrink-0 text-right text-[11px] font-medium tabular-nums text-[var(--fg)]">
          {left != null ? `${left}%` : "—"}
        </span>
      </div>
      {(detail || secondary.length > 0) && (
        <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-1 pl-3.5 text-[10.5px] text-[var(--fg-muted)]">
          {detail && (
            <span className={`inline-flex items-center gap-1 ${!held && main?.runs_out_at && left != null && left > 0 ? "text-[var(--warning)]" : ""}`}>
              {!held && main?.runs_out_at && left != null && left > 0 && <AlertTriangle aria-hidden className="size-2.5 shrink-0" />}
              {detail}
            </span>
          )}
          {secondary.map((w) => (
            <span
              key={w.id || w.label}
              data-window={w.id}
              className="rounded bg-[var(--surface-active)]/75 px-1.5 py-px text-[10px] tabular-nums text-[var(--fg-muted)]"
            >
              {shortWindowTag(w)} {Math.round(w.left_percent)}%
            </span>
          ))}
        </div>
      )}
    </li>
  );
}

function WindowGrid({ windows, missing }: { windows: PlanWindow[]; missing?: string[] }) {
  return (
    <div className="grid grid-cols-2 gap-2 py-2 max-sm:grid-cols-1">
      {windows.map((window) => {
        const left = Math.round(window.left_percent);
        const tone: Tone = left <= 0 ? "bad" : left <= 15 || window.runs_out_at ? "warn" : "good";
        const colour = tone === "good" ? "var(--accent)" : TONE[tone];
        return (
          <div
            key={window.id || window.label}
            data-window={window.id}
            className="min-w-0 rounded-lg border border-[var(--border)]/65 bg-[var(--surface-elevated)]/70 px-2 py-1.5 text-[10.5px]"
          >
            <div className="flex items-baseline justify-between gap-1">
              <span className="truncate font-medium text-[var(--fg)]">{window.label}</span>
              <span className="shrink-0 font-semibold tabular-nums text-[var(--fg)]">{left}%</span>
            </div>
            <div
              role="meter"
              aria-label={`${window.label}, left`}
              aria-valuenow={left}
              aria-valuemin={0}
              aria-valuemax={100}
              className="my-1.5 h-1 overflow-hidden rounded-full"
              style={{ background: `color-mix(in srgb, ${colour} 20%, transparent)` }}
            >
              <div className="h-full rounded-full" style={{ width: `${left}%`, background: colour }} />
            </div>
            <p className="truncate text-[10px] text-[var(--fg-muted)]">
              {left <= 0
                ? window.resets_at
                  ? `Back ${shortWhen(window.resets_at)}`
                  : "Used up"
                : window.runs_out_at
                  ? `Runs out ${shortWhen(window.runs_out_at)}`
                  : window.resets_at
                    ? `Resets ${shortWhen(window.resets_at)}`
                    : "No reset reported"}
            </p>
          </div>
        );
      })}
      {missing?.map((name) => (
        <div key={name} data-missing-window={name} className="min-w-0 rounded-lg border border-dashed border-[var(--border)] px-2 py-1.5 text-[10.5px]">
          <div className="flex items-baseline justify-between gap-1">
            <span className="truncate font-medium text-[var(--fg)]">{name}</span>
            <span className="shrink-0 text-[var(--fg-muted)]">Unknown</span>
          </div>
        </div>
      ))}
    </div>
  );
}

function CompactPlanRow({
  plan,
  open,
  onToggle,
}: {
  plan: Plan;
  open: boolean;
  onToggle: () => void;
}) {
  const state = stateOf(plan);
  const left = leftOf(plan);
  const tone = planTone(plan, left);
  const caption = planCaption(plan);
  const expandable = plan.subscriptions.length > 0 || plan.windows.length + (plan.missing?.length ?? 0) > 1 || Boolean(plan.local);

  const metric = plan.spent
    ? spentText(plan.spent)
    : plan.balance
    ? plan.balance.remaining_usd == null
      ? "—"
      : money(plan.balance.remaining_usd, plan.balance.currency)
    : plan.hours?.left != null
      ? `${whole(plan.hours.left)} h`
      : plan.local
        ? `${plan.local.online}/${plan.local.total}`
        : plan.note && left == null
          ? "Fresh"
          : left != null
            ? percent(left)
            : "—";

  const showBar = left != null && !plan.balance && !plan.local;
  const barColor = tone === "good" ? "var(--accent)" : TONE[tone];
  const badge =
    state.word === "Stale" || state.word === "Sign-in expired" || state.word === "Error"
      ? state
      : plan.balance?.low
        ? { word: "Low", tone: "warn" as Tone }
        : plan.subscriptions.length > 1
          ? { word: `${plan.with_some_left ?? 0}/${plan.subscriptions.length}`, tone: (plan.with_some_left ?? 0) > 0 ? ("quiet" as Tone) : ("bad" as Tone) }
          : null;

  const head = (
    <div className="min-w-0 flex-1">
      <div className="flex items-center gap-2">
        <StatusDot tone={tone} />
        <span className="min-w-0 truncate text-[12.5px] font-medium text-[var(--fg)]">{planName(plan)}</span>
        {badge && <Pill word={badge.word} tone={badge.tone} />}
        <div className="ml-auto flex shrink-0 items-center gap-2">
          {showBar && (
            <span className="w-14 shrink-0">
              <Meter parts={[{ width: clamp(left), color: barColor }]} />
            </span>
          )}
          <span
            className={`min-w-[2.75rem] text-right text-[12px] font-semibold tabular-nums ${
              tone === "bad" ? "text-[var(--danger)]" : tone === "quiet" ? "text-[var(--fg-muted)]" : "text-[var(--fg)]"
            }`}
          >
            {metric}
          </span>
          {expandable ? (
            <ChevronRight
              aria-hidden
              className={`size-3.5 shrink-0 text-[var(--fg-subtle)] transition-transform duration-150 ${open ? "rotate-90 text-[var(--fg-muted)]" : ""}`}
            />
          ) : (
            <span aria-hidden className="size-3.5 shrink-0" />
          )}
        </div>
      </div>
      {caption && (
        <p
          className={`mt-0.5 flex items-center gap-1 truncate pl-3.5 text-[10.5px] ${
            caption.warn ? "text-[var(--warning)]" : "text-[var(--fg-subtle)]"
          }`}
        >
          {caption.warn && <AlertTriangle aria-hidden className="size-2.5 shrink-0" />}
          <span className="truncate">{caption.text}</span>
        </p>
      )}
    </div>
  );

  return (
    <div data-plan={plan.id} data-plan-status={plan.status} className="min-w-0">
      {expandable ? (
        <button
          type="button"
          data-plan-toggle={plan.id}
          aria-expanded={open}
          onClick={onToggle}
          className="flex w-full items-center gap-2 px-3 py-2 text-left transition-colors hover:bg-[var(--surface-hover)]/70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--accent)]/60 touch:min-h-11"
        >
          {head}
        </button>
      ) : (
        <div className="flex w-full items-center gap-2 px-3 py-2">{head}</div>
      )}

      {open && expandable && (
        <div className="border-t border-[var(--border)]/55 bg-[var(--bg)]/45 px-3">
          {plan.subscriptions.length > 0 && (
            <ul className="divide-y divide-[var(--border)]/45">
              {plan.subscriptions.map((one) => (
                <AccountRow key={one.name} one={one} />
              ))}
            </ul>
          )}
          {plan.subscriptions.length === 0 && (plan.windows.length > 0 || plan.missing) && <WindowGrid windows={plan.windows} missing={plan.missing} />}
          {plan.local && (
            <ul className="space-y-1.5 py-2 text-[11px]">
              {plan.local.nodes.map((node) => (
                <li key={node.name} data-node={node.name} className="flex items-center gap-2">
                  <StatusDot tone={node.ok ? "good" : "quiet"} />
                  <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{node.name.split(" (")[0]}</span>
                  <span className="shrink-0 tabular-nums text-[var(--fg-muted)]">
                    {node.ok ? `${node.context_window.split(" ")[0]} · ${node.slots} slots` : "Off"}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}

function CardGroup({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <section className="mt-3 first:mt-2.5">
      <div className="mb-1 flex items-center justify-between gap-2 px-0.5 text-[10.5px] font-medium uppercase tracking-[0.04em] text-[var(--fg-subtle)]">
        <h3>{title}</h3>
        {aside && <span className="normal-case tracking-normal font-normal">{aside}</span>}
      </div>
      <div className="overflow-hidden rounded-xl border border-[var(--border)]/80 bg-[var(--surface)]/40 divide-y divide-[var(--border)]/60">
        {children}
      </div>
    </section>
  );
}

/** What agents can run on: subscriptions with what is left of them, balances, compute hours, local models and computers. */
export function TelemetryPopover({
  sys,
  syncingDrive,
  onSyncDrive,
  onRefresh,
  onOpenTailscale,
  onOpenProviders,
  onOpenUsage,
  onClose,
}: {
  sys: SystemStatusPayload;
  syncingDrive: boolean;
  onSyncDrive: () => void;
  onRefresh: () => void;
  onOpenTailscale: () => void;
  onOpenProviders: () => void;
  onOpenUsage: () => void;
  onClose: () => void;
}) {
  const [network, setNetwork] = useState<TailscaleStatus | null>(null);
  const [scope, setScope] = useState<Scope>("all");
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const dialogRef = useModalDialog({ onClose });
  const plans = usePlans();

  useEffect(() => {
    api.tailscaleStatus(false).then(setNetwork).catch(() => {});
  }, []);

  const go = (open: () => void) => () => {
    onClose();
    open();
  };
  const toggle = (id: string) => setExpanded((prev) => ({ ...prev, [id]: !prev[id] }));
  const refresh = () => {
    void plans.refresh();
    onRefresh();
  };

  const allPlans = plans.data?.plans ?? [];
  const subscriptions = useMemo(() => {
    const items = allPlans.filter((p) => p.kind === "plan");
    // Keep reporting subscriptions above unreporting ones (e.g., custom endpoints with no quota API).
    return [...items].sort((a, b) => Number(a.status === "not_reported") - Number(b.status === "not_reported"));
  }, [allPlans]);
  const computeAndBalances = useMemo(() => allPlans.filter((p) => p.kind === "balance" || p.kind === "hours"), [allPlans]);
  const localPlans = useMemo(() => allPlans.filter((p) => p.kind === "local"), [allPlans]);
  const peers = network?.peers ?? [];
  const hasInfra = computeAndBalances.length > 0 || localPlans.length > 0 || peers.length > 0 || sys.training.upload_enabled;

  const summary = useMemo(() => {
    const reporting = subscriptions.filter((p) => p.status !== "not_reported");
    const ready = reporting.filter((p) => p.status === "ok" || p.status === "stale").length;
    const exhausted = reporting.filter((p) => p.status === "exhausted").length;
    const attention = reporting.filter((p) => p.status === "error" || p.status === "signed_out").length;
    return { ready, exhausted, attention };
  }, [subscriptions]);

  const showPlans = scope === "all" || scope === "plans";
  const showInfra = scope === "all" || scope === "infra";

  return (
    <div
      className="nb-safe-area fixed inset-0 z-50 bg-black/25 backdrop-blur-[1px]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Models and subscriptions"
        data-telemetry="true"
        tabIndex={-1}
        className="nb-pop nb-glass-popover absolute bottom-12 left-3 flex max-h-[min(680px,calc(100%-64px))] w-[404px] max-w-[calc(100%-24px)] flex-col overflow-hidden rounded-2xl border border-[var(--border)] text-xs focus:outline-none"
        // Solid: rows of numbers are hard to read with the app showing through.
        style={{ background: "var(--surface-elevated)" }}
      >
        {/* Pinned Header */}
        <div className="shrink-0 border-b border-[var(--border)] px-3.5 py-2.5">
          <div className="flex items-center gap-2">
            <h2 className="min-w-0 truncate text-[13px] font-semibold tracking-[-0.01em] text-[var(--fg)]">Usage &amp; plans</h2>
            <span data-as-of="true" className="ml-auto shrink-0 text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
              {plans.data && `Updated ${asOf(plans.data)}`}
            </span>
            <div className="flex shrink-0 items-center gap-0.5">
              <RefreshButton busy={plans.refreshing} onClick={refresh} className={`${ICON} touch:size-11`} />
              <Tooltip label="Close" side="top">
                <button type="button" aria-label="Close" onClick={onClose} className={`${ICON} touch:size-11`}>
                  <X className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            </div>
          </div>

          {allPlans.length > 0 && (
            <div className="mt-2 flex items-center justify-between gap-2">
              {hasInfra ? (
                <div role="group" aria-label="Filter view" className="inline-flex rounded-lg bg-[var(--surface-active)]/70 p-0.5 text-[10.5px]">
                  {(
                    [
                      ["all", "All"],
                      ["plans", "Plans"],
                      ["infra", "Compute"],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      aria-pressed={scope === id}
                      onClick={() => setScope(id)}
                      className={`rounded-md px-2 py-0.5 font-medium transition-colors ${
                        scope === id
                          ? "bg-[var(--surface-elevated)] text-[var(--fg)] shadow-xs"
                          : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              ) : (
                <span />
              )}
              <div className="flex items-center gap-2 text-[10.5px] tabular-nums text-[var(--fg-muted)]">
                {summary.ready > 0 && (
                  <span className="inline-flex items-center gap-1">
                    <StatusDot tone="good" />
                    {summary.ready} ready
                  </span>
                )}
                {summary.exhausted > 0 && (
                  <span className="inline-flex items-center gap-1 text-[var(--danger)]">
                    <StatusDot tone="bad" />
                    {summary.exhausted} used up
                  </span>
                )}
                {summary.attention > 0 && (
                  <span className="inline-flex items-center gap-1 text-[var(--warning)]">
                    <StatusDot tone="warn" />
                    {summary.attention} issue
                  </span>
                )}
              </div>
            </div>
          )}
        </div>

        {/* Scrollable Body */}
        <div data-telemetry-body="true" className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden px-3.5 pb-3">
          {plans.error && (
            <p role="alert" className="mt-2.5 break-words rounded-lg border border-[var(--warning)]/40 bg-[var(--warning)]/10 px-2.5 py-2 text-[11px] text-[var(--fg)]">
              {plans.error}
            </p>
          )}
          {!plans.data && !plans.error && (
            <p role="status" className="mt-3 text-[12px] text-[var(--fg-muted)]">
              Asking…
            </p>
          )}
          {plans.data && allPlans.length === 0 && (
            <p className="mt-3 text-[12px] text-[var(--fg-muted)]">No subscription reports how much is left.</p>
          )}

          {showPlans && subscriptions.length > 0 && (
            <CardGroup title="Subscriptions" aside="Click a row for details">
              {subscriptions.map((plan) => (
                <CompactPlanRow key={plan.id} plan={plan} open={Boolean(expanded[plan.id])} onToggle={() => toggle(plan.id)} />
              ))}
            </CardGroup>
          )}

          {showInfra && computeAndBalances.length > 0 && (
            <CardGroup title="Compute & balances">
              {computeAndBalances.map((plan) => (
                <CompactPlanRow key={plan.id} plan={plan} open={Boolean(expanded[plan.id])} onToggle={() => toggle(plan.id)} />
              ))}
            </CardGroup>
          )}

          {showInfra && (localPlans.length > 0 || peers.length > 0 || sys.training.upload_enabled) && (
            <CardGroup
              title="Local & machines"
              aside={sys.cluster?.local_router_ok && <span className="tabular-nums">{sys.cluster.local_models_count} models</span>}
            >
              {localPlans.map((plan) => (
                <CompactPlanRow key={plan.id} plan={plan} open={Boolean(expanded[plan.id])} onToggle={() => toggle(plan.id)} />
              ))}

              {peers.length > 0 && (
                <div className="px-3 py-2">
                  <div className="mb-1.5 flex items-center justify-between gap-2 text-[11px]">
                    <span className="font-medium text-[var(--fg-muted)]">Computers</span>
                    <button type="button" onClick={go(onOpenTailscale)} className="text-[11px] font-medium text-[var(--accent)] hover:underline">
                      Manage
                    </button>
                  </div>
                  <div className="flex flex-wrap gap-x-3 gap-y-1 text-[11.5px]">
                    <span className="inline-flex items-center gap-1.5 text-[var(--fg)]">
                      <Laptop className="h-3 w-3 text-[var(--fg-muted)]" />
                      {network?.self_hostname || "This computer"}
                      <StatusDot tone="good" />
                    </span>
                    {peers.map((peer) => (
                      <span
                        key={peer.hostname}
                        className={`inline-flex min-w-0 items-center gap-1.5 ${peer.online ? "text-[var(--fg)]" : "text-[var(--fg-subtle)]"}`}
                      >
                        <Monitor className="h-3 w-3 shrink-0 text-[var(--fg-muted)]" />
                        <span className="truncate">{peer.hostname}</span>
                        <StatusDot tone={peer.online ? "good" : "quiet"} />
                      </span>
                    ))}
                  </div>
                </div>
              )}

              {sys.training.upload_enabled && (
                <div className="flex items-center justify-between gap-2 px-3 py-2 text-[11px]">
                  <span className="min-w-0 truncate tabular-nums text-[var(--fg-muted)]">
                    {sys.training.total_records.toLocaleString()} saved turns · {sys.training.pending_records.toLocaleString()} pending
                  </span>
                  <button
                    type="button"
                    onClick={onSyncDrive}
                    disabled={syncingDrive}
                    className="inline-flex shrink-0 items-center gap-1 font-medium text-[var(--accent)] hover:underline disabled:opacity-50"
                  >
                    <CloudUpload className="h-3 w-3" />
                    {syncingDrive ? "Copying…" : "Sync"}
                  </button>
                </div>
              )}
            </CardGroup>
          )}
        </div>

        {/* Sticky Footer */}
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-[var(--border)] bg-[var(--surface-elevated)] px-2.5 py-2">
          <button
            type="button"
            data-open-plans="true"
            onClick={go(() => {
              wantPlansAndLimits();
              onOpenUsage();
            })}
            className={`${LINK} inline-flex items-center gap-1 touch:py-2`}
          >
            Plans &amp; limits
            <ArrowRight aria-hidden className="size-3" />
          </button>
          <button type="button" onClick={go(onOpenProviders)} className={`${LINK} touch:py-2`}>
            {allPlans.length > 0 ? "Manage providers" : "Set up"}
          </button>
        </div>
      </div>
    </div>
  );
}
