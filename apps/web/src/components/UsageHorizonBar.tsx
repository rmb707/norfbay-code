import { memo, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { AlertTriangle, Flame, Gauge } from "lucide-react";
import { runsLocally, windowLabel } from "../contextWindows";
import { openPlansAndLimits } from "../deepLinks";
import { formatModelLabel, formatProviderName } from "../modelLabels";
import { ContextPopover } from "../usage/ContextPopover";
import { backAt, clamp, money, percent, resetTime, tokens } from "../usage/format";
import { behindText, countedText, totalOf } from "../usage/total";
import { paceOf, UsagePopover, type Pool, type Source } from "../usage/UsagePopover";
import { Tooltip } from "./Tooltip";
import type { ComposerContextStats } from "./ComposerDock";
import type { ProviderInstanceConfig, SystemStatusPayload, ThreadUsageTotals } from "../types";

type Props = {
  sys: SystemStatusPayload | null;
  providers: ProviderInstanceConfig[];
  providerId: string;
  model?: string;
  effort: string;
  isEmptyThread?: boolean;
  contextStats?: ComposerContextStats | null;
  onRolloverEpoch?: () => void;
  onCompact?: () => void;
  onCancelCompact?: () => void;
  compacting?: boolean;
  compactPending?: boolean;
  onToggleAutoCompact?: (on: boolean) => void;
  threadUsage?: ThreadUsageTotals | null;
  onRouteChange: (provider: string, model: string, effort: string) => void;
  onOpenProviders?: () => void;
};

function findPoolForProvider(
  pools: Pool[] | undefined,
  pid: string,
): Pool | undefined {
  if (!pools || !pid) return undefined;
  return (
    pools.find((x) => x.pool === pid) ??
    pools.find((x) => pid.startsWith(x.pool)) ??
    (pid === "claude-code"
      ? pools.find((x) => x.pool.startsWith("claude"))
      : undefined) ??
    (pid === "codex"
      ? pools.find((x) => x.pool.startsWith("codex"))
      : undefined)
  );
}

const RING = 5.75;

export const UsageHorizonBar = memo(function UsageHorizonBar({
  sys,
  providers,
  providerId,
  model,
  effort,
  isEmptyThread = false,
  contextStats,
  onRolloverEpoch,
  onCompact,
  onCancelCompact,
  compacting = false,
  compactPending = false,
  onToggleAutoCompact,
  threadUsage,
  onRouteChange,
  onOpenProviders,
}: Props) {
  const [activePopover, setActivePopover] = useState<null | "context" | "usage">(null);
  const containerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!activePopover) return;
    const onMouseDown = (e: MouseEvent) => {
      const at = e.target as Element;
      if (!containerRef.current?.contains(at) && !at.closest(".nb-horizon-popover")) {
        setActivePopover(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        setActivePopover(null);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [activePopover]);

  const auto = providerId === "frontier-orchestrator";
  const picked = auto ? sys?.orchestrator_preview : undefined;
  const id = picked?.provider_id ?? providerId;
  const provider = providers.find((p) => p.id === id);
  const balances = sys?.provider_balances ?? [];
  const balance = balances.find((b) => b.provider_id === id) ?? null;
  const pools = sys?.cluster?.pools ?? [];
  const name = formatProviderName(id, provider?.display_name ?? balance?.display_name);

  const source = ((): Source => {
    if (providerId === "fleet-local" || provider?.provider_tier === "local") return { kind: "local", nodes: sys?.cluster?.local_nodes ?? [] };
    if (!sys?.cluster) return { kind: "asking" };
    if (provider?.provider_tier === "open_router" || balance) return { kind: "balance", balance };
    const pool = findPoolForProvider(pools, id);
    if (!pool) return { kind: "unknown" };
    // Antigravity counts Google's own models and all others apart.
    const others = id === "antigravity" && /claude|opus|sonnet|gpt/i.test(picked?.model ?? model ?? "");
    const total = totalOf(pool.subscriptions, picked?.model ?? model);
    // Without limits of their own nobody knows, and the week of Google's models says nothing about them.
    const theirs = others ? (pool.windows ?? []).filter((w) => w.id.startsWith("3p-") && (!w.resets_at_utc || Date.parse(w.resets_at_utc) > Date.now())) : [];
    if (others && !total && theirs.length === 0 && pool.windows?.some((w) => w.id.startsWith("gemini-"))) return { kind: "unknown" };
    const main = (others ? (theirs.find((w) => w.id === "3p-weekly") ?? theirs[0]) : pool.windows?.find((w) => w.id === "gemini-weekly")) ?? pool.weekly_window ?? null;
    return { kind: "quota", pool, main: pool.windows?.find((w) => w.id === main?.id && w.model === main?.model) ?? main, total };
  })();

  const total = source.kind === "quota" ? source.total : null;
  let left = "";
  let tone: "warn" | "bad" | "" = "";
  let more = "";
  if (source.kind === "local") {
    left = "Free";
    tone = source.nodes.length > 0 && !source.nodes.some((node) => node.ok) ? "warn" : "";
  } else if (source.kind === "balance" && balance?.available != null) {
    left = money(balance.available, balance.currency);
    tone = balance.status === "critical" || balance.status === "exhausted" ? "bad" : balance.status === "low" ? "warn" : "";
  } else if (total) {
    left = percent(total.now);
    const pace = paceOf({ left_percent: total.now }).tone;
    tone = pace === "bad" || pace === "warn" ? pace : "";
    more = total.used_up
      ? [total.back && `The first one is back ${resetTime(total.back, null)}.`, behindText(total)].filter(Boolean).join(" ")
      : [`The fullest one has ${percent(total.best)}`, total.next_reset && `the next one resets ${resetTime(total.next_reset, null)}`].filter(Boolean).join(", ");
  } else if (source.kind === "quota") {
    const of = source.main ?? source.pool;
    const pace = paceOf(of).tone;
    const windows = source.pool.windows ?? [];
    const short =
      windows.find((w) => w.id === (source.main?.id.startsWith("3p-") ? "3p-5h" : "gemini-5h")) ??
      windows.find((w) => w.id === "five_hour" || w.id === "muse-5h" || (!w.model && w.duration_minutes === 300 && !/^(gemini|3p)-/.test(w.id)));
    // A used-up 5 hours stops it, however much of the week is left.
    const spent = [of, short].filter((w) => w?.left_percent != null && w.left_percent <= 0);
    const resets = spent.length > 0
      ? resetTime(backAt(spent.map((w) => w?.resets_at_utc)), null)
      : resetTime(of.resets_at_utc, source.main?.resets_at_pacific ?? source.pool.reset_pacific);
    if (of.left_percent != null) left = percent(of.left_percent);
    // With most of the week still there, a fast start is not worth an alarm. The details show the pace either way.
    tone = spent.length > 0 ? "bad" : clamp(of.left_percent) < 60 && (pace === "bad" || pace === "warn") ? pace : "";
    more = [short && `${percent(short.left_percent)} left of 5 hours`, resets && `resets ${resets}`].filter(Boolean).join(" · ");
  }
  const says =
    source.kind === "local"
      ? "Local models, free"
      : `${auto ? "Auto: " : ""}${name}${left ? `, ${left} left${total ? `${total.used_up ? " right now" : ""} over ${countedText(total)}` : source.kind === "quota" && /week/i.test(source.main?.label ?? "") ? " this week" : ""}` : ""}`;

  const usable = (provider: string) => providers.find((p) => p.enabled && p.id === provider);
  const localProvider = usable("fleet-local") ?? providers.find((p) => p.enabled && runsLocally(p));
  const switchTo = (target: ProviderInstanceConfig | undefined) => {
    if (!target) return;
    onRouteChange(target.id, target.id === "fleet-local" ? "local-auto" : target.default_model || "auto", effort);
    setActivePopover(null);
  };

  // How much of the model's window its latest call used; nothing is claimed before that is measured.
  const ctxWin = Math.max(1, contextStats?.contextWindow ?? 262_144);
  const ctxUsed = isEmptyThread ? 0 : Math.max(0, contextStats?.tokensUsed ?? 0);
  const ctxMeasured = ctxUsed > 0;
  const hasContext = Boolean(contextStats && contextStats.contextWindow > 0);
  const ctxPct = Math.round(Math.min(100, (ctxUsed / ctxWin) * 100));
  // An agent that makes room by itself needs nobody then.
  const ctxTone = ctxPct < (contextStats?.makesOwnRoom ? 80 : 60) ? "healthy" : ctxPct < 80 || contextStats?.makesOwnRoom ? "warm" : "critical";
  const ctxAccentColor = { critical: "var(--danger)", warm: "var(--warning)", healthy: "var(--success)" }[ctxTone];

  const ctxOpen = activePopover === "context";
  const usageOpen = activePopover === "usage";

  const shell = containerRef.current?.closest("[data-composer-shell]");

  return (
    <div ref={containerRef} className="flex shrink-0 items-center gap-0.5">
      {hasContext && (
        <Tooltip
          label={ctxMeasured ? `Context ${ctxPct}% full` : `Room for ${windowLabel(ctxWin)} tokens`}
          hint={
            ctxMeasured
              ? `${tokens(ctxUsed)} of ${windowLabel(ctxWin)} tokens. Click for details.`
              : contextStats?.keepsSizeToItself
                ? "This agent doesn't say how full it is."
                : "How full it is shows after the next reply."
          }
          tone={ctxTone === "critical" ? "danger" : ctxTone === "warm" ? "warning" : "success"}
          side="top"
          disabled={ctxOpen}
        >
          <button
            type="button"
            role="meter"
            aria-label={
              ctxMeasured
                ? `Context ${ctxPct}% full: ${tokens(ctxUsed)} of ${windowLabel(ctxWin)} tokens`
                : `Context not measured yet: room for ${windowLabel(ctxWin)} tokens`
            }
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={ctxPct}
            aria-expanded={ctxOpen}
            aria-controls="nb-context-breakdown-popover"
            data-context-bar="true"
            data-context-pct={ctxPct}
            onClick={() => setActivePopover((cur) => (cur === "context" ? null : "context"))}
            className={`nb-composer-pick nb-c-hide-8 gap-1 px-1 tabular-nums ${ctxOpen ? "nb-composer-pick-open" : ""} ${
              ctxTone === "critical" ? "text-[var(--danger)]" : ctxTone === "warm" ? "text-[var(--warning)]" : ""
            }`}
          >
            <svg className={`size-4 shrink-0 -rotate-90 ${ctxMeasured ? "nb-c-sign" : ""}`} viewBox="0 0 16 16" fill="none" strokeWidth="2.25" aria-hidden="true">
              <circle cx="8" cy="8" r={RING} stroke="color-mix(in srgb, var(--fg) 16%, transparent)" />
              {ctxMeasured && (
                <circle
                  cx="8"
                  cy="8"
                  r={RING}
                  stroke={ctxAccentColor}
                  strokeLinecap="round"
                  pathLength={100}
                  // A visible arc as soon as anything is used, so 4% clearly differs from 0%.
                  strokeDasharray={`${Math.max(ctxPct, 8)} 100`}
                  className="transition-[stroke-dasharray] duration-500 ease-out"
                />
              )}
            </svg>
            {ctxMeasured && (
              <span className="nb-c-hide-7">Ctx {ctxPct}%</span>
            )}
          </button>
        </Tooltip>
      )}

      <Tooltip
        label={says}
        hint={[more, "Click for details"].filter(Boolean).join(" · ")}
        tone={tone === "bad" ? "danger" : tone === "warn" ? "warning" : source.kind === "local" ? "success" : "accent"}
        side="top"
        disabled={usageOpen}
      >
        <button
          type="button"
          aria-label={says}
          aria-expanded={usageOpen}
          aria-controls="nb-usage-horizon-popover"
          data-usage-horizon="true"
          data-usage-kind={source.kind}
          data-usage-alert={tone === "bad" || tone === "warn" || ctxTone !== "healthy" ? "true" : undefined}
          onClick={() => setActivePopover((cur) => (cur === "usage" ? null : "usage"))}
          // The number alone stays in a narrow message box, as long as the name of the model has room beside it.
          className={`nb-composer-pick nb-c-hide-9 gap-1 px-1 tabular-nums ${usageOpen ? "nb-composer-pick-open" : ""} ${
            tone === "bad" ? "text-[var(--danger)]" : tone === "warn" ? "text-[var(--warning)]" : ""
          }`}
        >
          {tone === "bad" ? <Flame className="size-3 shrink-0" /> : tone === "warn" ? <AlertTriangle className="size-3 shrink-0" /> : (source.kind === "quota" || !left) && <Gauge className={`size-3 shrink-0 ${left ? "nb-c-sign nb-c-hide-8" : ""}`} />}
          {source.kind === "quota" && left && <span className="nb-c-hide-7">Quota</span>}
          {left}
          {source.kind === "quota" && left && <span className="nb-c-hide-1 font-normal opacity-75">left</span>}
        </button>
      </Tooltip>

      {shell &&
        createPortal(
          <>
            {ctxOpen && hasContext && (
              <ContextPopover
                fill={{
                  used: ctxUsed,
                  size: ctxWin,
                  instructions: Math.min(ctxUsed, Math.max(0, contextStats?.instructionTokens ?? 0)),
                  cached: Math.min(ctxUsed, Math.max(0, contextStats?.cachedTokens ?? 0)),
                  color: ctxAccentColor,
                }}
                largerWindow={contextStats?.largerWindow}
                offersMore={contextStats?.offersMore ?? false}
                makesOwnRoom={contextStats?.makesOwnRoom ?? false}
                keepsSizeToItself={contextStats?.keepsSizeToItself ?? false}
                compacting={compacting}
                compactPending={compactPending}
                autoCompact={sys?.auto_compact ?? true}
                autoCompactPercent={sys?.auto_compact_percent ?? 80}
                onCompact={onCompact}
                onCancelCompact={onCancelCompact}
                onToggleAutoCompact={onToggleAutoCompact}
                onStartFresh={
                  onRolloverEpoch &&
                  (() => {
                    setActivePopover(null);
                    onRolloverEpoch();
                  })
                }
              />
            )}
            {usageOpen && (
              <UsagePopover
                title={name}
                auto={picked ? formatModelLabel(picked.model) : undefined}
                current={source.kind === "quota" ? source.pool.pool : source.kind === "local" ? "fleet-local" : id}
                source={source}
                thread={threadUsage}
                canUse={(provider) => Boolean(usable(provider))}
                onUse={(provider) => switchTo(usable(provider))}
                actions={{
                  local: source.kind !== "local" && localProvider ? () => switchTo(localProvider) : undefined,
                  auto: !auto && usable("frontier-orchestrator") ? () => switchTo(usable("frontier-orchestrator")) : undefined,
                }}
                onOpenPlans={() => {
                  setActivePopover(null);
                  openPlansAndLimits();
                }}
                onOpenProviders={
                  onOpenProviders &&
                  (() => {
                    setActivePopover(null);
                    onOpenProviders();
                  })
                }
              />
            )}
          </>,
          shell,
        )}
    </div>
  );
});
