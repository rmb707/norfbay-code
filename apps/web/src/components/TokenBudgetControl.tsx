import { Check, ChevronDown } from "lucide-react";
import { memo, useLayoutEffect, useState } from "react";
import { windowLabel } from "../contextWindows";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import { Tooltip } from "./Tooltip";

export const REPLY_LIMITS = [null, 4096, 8192, 16384, 32768, 65536];
const SMALLEST = 64;

export function formatTokenBudget(tokens?: number | null): string {
  if (!tokens || tokens <= 0) return "No limit";
  if (tokens < 1000) return String(tokens);
  if (tokens % 1024 === 0) return `${tokens / 1024}K`;
  return tokens >= 1_000_000 ? `${Math.round(tokens / 100_000) / 10}M` : `${Math.round(tokens / 100) / 10}K`;
}

export const formatWindowTokens = (tokens?: number | null) => windowLabel(tokens || 131_072);

/** Reads "16384" or "16k". Null means no limit, undefined that it isn't a number. */
function parseLimit(text: string): number | null | undefined {
  const typed = text.trim();
  if (!typed) return null;
  const [, digits, k] = /^(\d+(?:\.\d+)?)\s*(k?)$/i.exec(typed) ?? [];
  return digits === undefined ? undefined : Math.round(Number(digits) * (k ? 1024 : 1)) || null;
}

/** The longest reply a model may write, in tokens. */
export const TokenBudgetControl = memo(function TokenBudgetControl({
  value,
  contextWindow,
  tier,
  modelLabel,
  disabled = false,
  dataKey,
  onChange,
}: {
  value: number | null;
  contextWindow?: number | null;
  tier: "local" | "open_router" | "frontier" | "orchestrator";
  modelLabel?: string;
  disabled?: boolean;
  dataKey?: string;
  onChange: (next: number | null) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [draft, setDraft] = useState("");
  const [problem, setProblem] = useState("");
  const [above, setAbove] = useState(true);
  const most = Math.max(SMALLEST, contextWindow || (tier === "local" ? 262_144 : 131_072));
  const limited = value !== null && value > 0;
  const label = formatTokenBudget(value);

  useLayoutEffect(() => {
    if (!open) return;
    setDraft(limited ? String(value) : "");
    setProblem("");
    const box = triggerRef.current?.getBoundingClientRect();
    const floor = triggerRef.current?.closest("main")?.getBoundingClientRect().bottom ?? window.innerHeight;
    setAbove(!box || Math.min(window.innerHeight, floor) - box.bottom < 260);
  }, [open]);

  const choose = (next: number | null) => {
    onChange(next === null ? null : Math.min(most, Math.max(SMALLEST, next)));
    setOpen(false);
    triggerRef.current?.focus();
  };
  const setTyped = () => {
    const typed = parseLimit(draft);
    if (typed === undefined) setProblem("Type a number, like 16384 or 24k");
    else choose(typed);
  };

  return (
    <div ref={wrapRef} className="relative inline-flex">
      <Tooltip label={`Longest reply: ${limited ? label : "no limit"}`} hint="How much the model may write in one reply" side="top" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          disabled={disabled}
          aria-label={`Longest reply${modelLabel ? ` for ${modelLabel}` : ""}: ${label}`}
          aria-haspopup="dialog"
          aria-expanded={open}
          data-token-budget={dataKey}
          onClick={() => setOpen(!open)}
          className={`nb-composer-pick border border-[var(--border)] disabled:opacity-40 ${
            open ? "nb-composer-pick-open" : limited ? "text-[var(--accent)]" : ""
          }`}
        >
          {limited ? (
            <span className="tabular-nums">{label} reply</span>
          ) : (
            <span>No reply limit</span>
          )}
          <ChevronDown className={`size-2.5 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`} />
        </button>
      </Tooltip>

      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="dialog"
          aria-label="Longest reply"
          className={`nb-pop nb-glass-popover absolute right-0 z-50 w-[272px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] rounded-2xl p-3 text-xs text-[var(--fg)] ${above ? "bottom-full mb-2" : "top-full mt-1.5"}`}
        >
          <p className="font-semibold">Longest reply</p>
          <p className="mt-0.5 text-[11px] leading-relaxed text-[var(--fg-muted)]">
            In tokens; 1K is about 750 words. A reply that reaches the limit stops there.
          </p>
          <div className="mt-2.5 grid grid-cols-3 gap-1.5">
            {REPLY_LIMITS.map((preset) => {
              const picked = preset === null ? !limited : value === preset;
              return (
                <button
                  key={preset ?? "none"}
                  type="button"
                  aria-pressed={picked}
                  disabled={preset !== null && preset > most}
                  data-token-preset={preset ?? "unlimited"}
                  onClick={() => choose(preset)}
                  className={`inline-flex items-center justify-center gap-1 whitespace-nowrap rounded-lg px-2 py-1.5 tabular-nums text-[11px] transition-colors disabled:opacity-35 ${
                    picked
                      ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                      : "bg-[var(--surface-hover)] hover:bg-[var(--surface-active)]"
                  }`}
                >
                  {picked && <Check className="size-3 shrink-0" />}
                  {formatTokenBudget(preset)}
                </button>
              );
            })}
          </div>
          <form
            className="mt-2 flex items-center gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              setTyped();
            }}
          >
            <input
              inputMode="numeric"
              aria-label="Another limit"
              data-token-custom-input="true"
              value={draft}
              placeholder={`Another limit, up to ${windowLabel(most)}`}
              onChange={(e) => {
                setDraft(e.target.value);
                setProblem("");
              }}
              className="min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 py-1.5 tabular-nums text-[11px] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
            />
            <button
              type="submit"
              data-token-custom-apply="true"
              className="rounded-lg bg-[var(--accent)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent-fg)] hover:brightness-110"
            >
              Set
            </button>
          </form>
          {problem && (
            <p role="alert" className="mt-1.5 text-[11px] text-[var(--danger)]">
              {problem}
            </p>
          )}
        </div>
      )}
    </div>
  );
});
