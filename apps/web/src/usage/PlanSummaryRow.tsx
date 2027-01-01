import { AlertTriangle, RefreshCw } from "lucide-react";
import { formatProviderName } from "../modelLabels";
import { ago, backAt, clamp, moment, money, percent } from "./format";
import { Meter, TONE, type Tone } from "./Meter";
import { behindText, countedText, counts, mainWindow, totalOf } from "./total";
import type { Plan, PlanAccount, PlanWindow } from "./usage";

export { mainWindow };

export const planName = (plan: Plan) => formatProviderName(plan.id, plan.name ?? undefined);

/** Turn raw machine codes like `quota_exhausted` or `rate_limited` into plain words. */
export function humanReason(raw: string | null | undefined): string {
  if (!raw) return "";
  switch (raw.trim().toLowerCase()) {
    case "quota_exhausted":
      return "used up";
    case "rate_limited":
      return "Rate limited — retrying later";
    case "telemetry_unavailable":
      return "Usage check temporarily unavailable";
    case "disabled":
      return "paused";
    default:
      return raw.replace(/_/g, " ");
  }
}

export function stateOf(plan: Plan): { word: string; tone: Tone } {
  if (plan.status === "error") return { word: "Error", tone: "bad" };
  if (plan.status === "signed_out") return { word: "Sign-in expired", tone: "warn" };
  if (plan.status === "stale") return { word: "Stale", tone: "warn" };
  if (plan.status === "not_reported") return { word: "Not reported", tone: "quiet" };
  if (plan.subscriptions.length > 0 && plan.subscriptions.every((one) => !one.on)) return { word: "Switched off", tone: "quiet" };
  if (plan.status === "exhausted") return { word: "Used up", tone: "bad" };
  return { word: "Active", tone: "good" };
}

/** When an account can go on. A limit of a single model doesn't hold it up. */
export const backOf = (windows: PlanWindow[]) => backAt(windows.filter((w) => w.left_percent <= 0 && !w.model).map((w) => w.resets_at));

/** "At least $3.07": replies without a known price are missing in it. */
export const spentText = ({ amount, currency, partial }: NonNullable<Plan["spent"]>) => `${partial ? "At least " : ""}${money(amount, currency)}`;

const whole = (n: number) => Math.round(n).toLocaleString();

/** How many percent a row says can be used: of all subscriptions of a hub together, or else of the limit that says most. */
export function leftOf(plan: Plan): number | null {
  if (plan.hours?.used_percent != null) return 100 - plan.hours.used_percent;
  if (plan.status === "not_reported") return null;
  return totalOf(plan.subscriptions)?.now ?? mainWindow(plan.subscriptions.find((one) => one.on)?.windows ?? plan.windows)?.left_percent ?? null;
}

/** All subscriptions of a hub as one. */
function Together({ plan }: { plan: Plan }) {
  const total = totalOf(plan.subscriptions);
  if (!total) return null;
  const tone: Tone = total.now <= 0 ? "bad" : total.now <= 15 ? "warn" : "good";
  return (
    <div data-plan-total={Math.round(total.now)} className="mt-1 text-[11px] text-[var(--fg-muted)]">
      <p className="tabular-nums">
        <span className="text-[15px] font-semibold text-[var(--fg)]">{percent(total.now)}</span> left {total.used_up ? "right now" : "in total"}, over {countedText(total)}
      </p>
      <span className="my-1.5 block">
        <Meter parts={[{ width: clamp(total.now), color: TONE[tone] }]} />
      </span>
      {total.used_up
        ? (total.back || behindText(total)) && <p>{[total.back && `The first one is back ${moment(total.back)}.`, behindText(total)].filter(Boolean).join(" ")}</p>
        : total.next_reset && <p>The next one resets {moment(total.next_reset)}.</p>}
    </div>
  );
}

export function Pill({ word, tone }: { word: string; tone: Tone }) {
  return (
    <span className="shrink-0 rounded-full px-1.5 py-px text-[10.5px] font-medium" style={{ color: TONE[tone], background: `color-mix(in srgb, ${TONE[tone]} 14%, transparent)` }}>
      {word}
    </span>
  );
}

export function RefreshButton({ busy, onClick, className }: { busy: boolean; onClick: () => void; className: string }) {
  return (
    <button type="button" data-refresh-plans="true" aria-label="Refresh" title="Ask every provider again" aria-busy={busy} disabled={busy} onClick={onClick} className={className}>
      <RefreshCw aria-hidden className={`size-3.5 ${busy ? "animate-spin motion-reduce:animate-none" : ""}`} />
    </button>
  );
}

function Windows({ windows, missing, dense }: { windows: PlanWindow[]; missing?: string[]; dense?: boolean }) {
  return (
    <div className={`mt-2 grid gap-x-6 gap-y-3 ${dense ? "grid-cols-1" : "grid-cols-2 max-sm:grid-cols-1"}`}>
      {windows.map((window) => {
        const left = Math.round(window.left_percent);
        const colour = left <= 0 ? "var(--danger)" : left < 15 || window.runs_out_at ? "var(--warning)" : "var(--accent)";
        return (
          <div key={window.id || window.label} data-window={window.id} className="min-w-0 text-[11px] text-[var(--fg-muted)]">
            <div className="flex items-baseline justify-between gap-2">
              <span className="truncate">{window.label}</span>
              <span className="shrink-0 tabular-nums text-[var(--fg)]">{left}% left</span>
            </div>
            <div role="meter" aria-label={`${window.label}, left`} aria-valuenow={left} aria-valuemin={0} aria-valuemax={100} className="my-1.5 h-1.5 overflow-hidden rounded-full" style={{ background: `color-mix(in srgb, ${colour} 18%, transparent)` }}>
              <div className="h-full rounded-full" style={{ width: `${left}%`, background: colour }} />
            </div>
            {left <= 0 ? (
              <span>{window.resets_at ? `Used up. Comes back ${moment(window.resets_at)}` : "Used up"}</span>
            ) : window.runs_out_at ? (
              <span className="flex items-start gap-1 text-[var(--fg)]">
                <AlertTriangle size={12} aria-hidden className="mt-px shrink-0 text-[var(--warning)]" />
                <span>
                  {window.pace === "today" ? "At today's pace" : "At this pace"} it runs out {moment(window.runs_out_at)}. It resets {moment(window.resets_at!)}.
                </span>
              </span>
            ) : (
              <span>
                {window.resets_at ? `Resets ${moment(window.resets_at)}.` : "It does not say when it resets."}
                {window.pace === "today" ? " Lasts at today's pace." : window.pace ? " Lasts at this pace." : ""}
              </span>
            )}
          </div>
        );
      })}
      {missing?.map((name) => (
        <div key={name} data-missing-window={name} className="min-w-0 text-[11px] text-[var(--fg-muted)]">
          <div className="flex items-baseline justify-between gap-2">
            <span className="truncate">{name}</span>
            <span className="shrink-0">Unknown</span>
          </div>
          <div aria-hidden className="my-1.5 h-1.5 rounded-full border border-dashed border-[var(--border-strong)]" />
          <span>Its maker did not say how much is left.</span>
        </div>
      ))}
    </div>
  );
}

function Account({ one, dense }: { one: PlanAccount; dense?: boolean }) {
  const back = one.resets_at ?? backOf(one.windows);
  return (
    <li data-subscription={one.name} className="py-2.5 last:pb-0">
      <div className="flex items-center gap-2">
        <h5 className={`min-w-0 truncate text-[12px] ${one.on ? "text-[var(--fg)]" : "text-[var(--fg-muted)]"}`}>{one.name}</h5>
        {!one.on ? (
          <Pill word="Switched off" tone="quiet" />
        ) : one.stale ? (
          <Pill word="Cached" tone="warn" />
        ) : (
          mainWindow(one.windows)?.left_percent === 0 && <Pill word="Used up" tone="bad" />
        )}
      </div>
      {!one.on ? (
        <p className="mt-0.5 text-[11px] text-[var(--fg-muted)]">
          Switched off in the hub{one.disabled_reason ? `: ${humanReason(one.disabled_reason)}` : ""}.{back ? ` Back ${moment(back)}.` : ""}
        </p>
      ) : one.windows.length > 0 ? (
        <Windows windows={one.windows} dense={dense} />
      ) : !one.error ? (
        <p className="mt-0.5 text-[11px] text-[var(--fg-muted)]">No usage data yet.</p>
      ) : null}
      {one.error && <p className="mt-1 break-words text-[11px] text-[var(--warning)]">{humanReason(one.error)}</p>}
    </li>
  );
}

function Body({ plan, dense }: { plan: Plan; dense?: boolean }) {
  const quiet = (text: string) => <p className="mt-0.5 text-[11px] text-[var(--fg-muted)]">{text}</p>;
  if (plan.local) {
    return (
      <>
        {quiet(`${plan.local.online} of ${plan.local.total} online`)}
        <ul className="mt-1.5 space-y-1 text-[11.5px]">
          {plan.local.nodes.map((node) => (
            <li key={node.name} data-node={node.name} className="flex items-center gap-2">
              <span aria-hidden className="size-1.5 shrink-0 rounded-full" style={{ background: node.ok ? "var(--success)" : "var(--fg-subtle)" }} />
              <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{node.name.split(" (")[0]}</span>
              <span className="shrink-0 tabular-nums text-[var(--fg-muted)]">
                {node.ok ? `${node.context_window.split(" ")[0]} context · ${node.slots} at once` : "Off"}
              </span>
            </li>
          ))}
        </ul>
      </>
    );
  }
  const { balance, hours, spent } = plan;
  if (spent) {
    return (
      <div className="mt-0.5 text-[11px] text-[var(--fg-muted)]">
        <p>
          {spent.partial && "At least "}
          <span className="text-[15px] font-semibold tabular-nums text-[var(--fg)]">{money(spent.amount, spent.currency)}</span>
          {spent.limit != null && ` of ${money(spent.limit, spent.currency)}`} {spent.when}
        </p>
        {spent.limit != null && spent.limit > 0 && (
          <span className="my-1.5 block">
            <Meter parts={[{ width: clamp((spent.amount / spent.limit) * 100), color: TONE[spent.amount >= spent.limit ? "bad" : plan.balance?.low ? "warn" : "good"] }]} />
          </span>
        )}
        <p>
          {spent.counted_here
            ? "NB Code's own count, without what you used elsewhere."
            : spent.held
              ? `The limit for ${spent.held}.${spent.resets_at ? ` Resets ${moment(spent.resets_at)}.` : ""}`
              : `Billed beyond what your plan includes.${spent.no_limit ? " No limit is set." : ""}`}
        </p>
      </div>
    );
  }
  if (balance && balance.remaining_usd != null) {
    return (
      <p className="mt-0.5 text-[11px] text-[var(--fg-muted)]">
        <span className="text-[15px] font-semibold tabular-nums text-[var(--fg)]">{money(balance.remaining_usd, balance.currency)}</span> left
      </p>
    );
  }
  if (hours) {
    const numbers = [
      hours.left != null && `${whole(hours.left)}${hours.total != null ? ` / ${whole(hours.total)}` : ""} h left`,
      hours.active_count != null && `${hours.active_count} active`,
    ].filter(Boolean);
    return (
      <div className="mt-1 text-[11px] text-[var(--fg-muted)]">
        <p className="tabular-nums text-[var(--fg)]">{numbers.join(" · ")}</p>
        {hours.used_percent != null && (
          <span className="my-1.5 block">
            <Meter parts={[{ width: clamp(100 - hours.used_percent), color: TONE[hours.used_percent >= 85 ? "warn" : "good"] }]} />
          </span>
        )}
        {hours.resets_at && <p>Resets {moment(hours.resets_at)}.</p>}
      </div>
    );
  }
  if (plan.subscriptions.length > 0) {
    return (
      <ul className="mt-1 divide-y divide-[var(--border)]/70">
        {plan.subscriptions.map((one) => <Account key={one.name} one={one} dense={dense} />)}
      </ul>
    );
  }
  if (plan.windows.length > 0 || plan.missing) return <Windows windows={plan.windows} missing={plan.missing} dense={dense} />;
  if (plan.note) return quiet(plan.note);
  return quiet(plan.kind === "balance" ? "Doesn't report a balance." : "Doesn't report quota.");
}

/** One provider with everything it says: every limit of every account, a balance, hours or computers. */
export function PlanSummaryRow({ plan, dense }: { plan: Plan; dense?: boolean }) {
  const shared = plan.subscriptions.length;
  return (
    <div className={dense ? "py-2.5 first:pt-0 last:pb-0" : "px-3.5 py-3"} data-plan={plan.id} data-plan-status={plan.status}>
      <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
        <h4 className="min-w-0 truncate text-[12.5px] font-medium text-[var(--fg)]">{planName(plan)}</h4>
        <Pill {...stateOf(plan)} />
        {plan.balance?.low && <Pill word="Low" tone="warn" />}
        {plan.observed_at && <span data-updated="true" className="ml-auto shrink-0 text-[10.5px] text-[var(--fg-subtle)]">Updated {ago(plan.observed_at)}</span>}
      </div>
      {shared > 1 && <p className="text-[11px] text-[var(--fg-subtle)]">{shared} subscriptions, {plan.with_some_left || "none"} with something left</p>}
      {plan.error && <p data-plan-error="true" className="mt-1 break-words text-[11px] text-[var(--warning)]">{plan.error}</p>}
      <Together plan={plan} />
      <Body plan={plan} dense={dense} />
    </div>
  );
}

const KINDS = [["plan", "Subscriptions"], ["balance", "Balances"], ["hours", "Compute hours"], ["local", "Local"]] as const;

/** The rows by what they are, leaving out the kinds there are none of. */
export const grouped = (plans: Plan[]) =>
  KINDS.map(([kind, title]) => ({ title, plans: plans.filter((plan) => plan.kind === kind) })).filter((group) => group.plans.length > 0);

/** One line: the name, how much is left as a bar where it has one, and as a number. */
export function PlanLine({ plan }: { plan: Plan }) {
  const state = stateOf(plan);
  const left = leftOf(plan);
  const accounts = plan.subscriptions.filter(counts).length;
  const value = plan.spent
    ? `${spentText(plan.spent)} spent`
    : plan.balance
    ? plan.balance.remaining_usd == null ? "—" : money(plan.balance.remaining_usd, plan.balance.currency)
    : plan.hours?.left != null
      ? `${whole(plan.hours.left)} h`
      : plan.local
        ? `${plan.local.online}/${plan.local.total} online`
        : plan.note && left == null
          ? "Fresh"
          : left == null ? "—" : accounts > 1 ? `${plan.with_some_left ?? 0}/${accounts} · ${percent(left)}` : percent(left);
  const tone: Tone = state.tone === "bad" || state.tone === "warn" ? state.tone : plan.balance?.low || (left != null && left <= 15) ? "warn" : "good";
  return (
    <span data-plan-line={plan.id} className="flex min-h-5 items-center gap-3 tabular-nums">
      <span className="min-w-0 flex-1 truncate text-start">
        {planName(plan)}
        {state.word !== "Active" && <span className="ml-1.5 text-[11px]" style={{ color: TONE[state.tone] }}>{state.word}</span>}
        {plan.balance?.low && <span className="ml-1.5 text-[11px]" style={{ color: TONE.warn }}>Low</span>}
      </span>
      {left != null && !plan.balance && !plan.local && (
        <span className="w-20 shrink-0"><Meter parts={[{ width: clamp(left), color: TONE[tone] }]} /></span>
      )}
      <span className="min-w-11 shrink-0 text-end text-[var(--fg-muted)]">{value}</span>
    </span>
  );
}
