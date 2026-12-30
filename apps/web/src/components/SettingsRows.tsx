import { useState, type ReactNode } from "react";

export const PRIMARY = "rounded-lg bg-[var(--accent)] px-3.5 py-1.5 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40";
export const SECONDARY = "rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)] disabled:opacity-40";
export const QUIET = "rounded-lg px-2 py-1 text-[11px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40";
export const FIELD = "h-8 min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]";

/** Settings that belong together: one surface, with hairlines between the rows. */
export function SettingsGroup({
  title,
  hint,
  action,
  children,
}: {
  title?: ReactNode;
  hint?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section data-setting={typeof title === "string" ? title : undefined}>
      {(title || action) && (
        <div className="mb-2 flex min-h-7 items-center justify-between gap-3 px-1">
          <h2 className="text-[13px] font-semibold text-[var(--fg)]">{title}</h2>
          {action}
        </div>
      )}
      <div className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/70">
        {children}
      </div>
      {hint && <p className="mt-1.5 px-1 text-[11px] leading-relaxed text-[var(--fg-subtle)]">{hint}</p>}
    </section>
  );
}

export function SettingsRow({ label, hint, children }: { label: ReactNode; hint?: ReactNode; children?: ReactNode }) {
  return (
    <div
      data-setting={typeof label === "string" ? label : undefined}
      className="flex min-h-11 flex-wrap items-center justify-between gap-x-4 gap-y-2 px-3.5 py-2"
    >
      {/* A wide control goes below its words on a phone, instead of squeezing them. */}
      <div className="min-w-0 flex-[1_1_6rem]">
        <div className="text-[12.5px] text-[var(--fg)]">{label}</div>
        {hint && <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">{hint}</div>}
      </div>
      {children && <div className="flex max-w-full shrink-0 items-center gap-2">{children}</div>}
    </div>
  );
}

/** A button that removes something. The first press asks, the second one does it. */
export function ConfirmButton({
  label,
  question,
  confirm = "Remove",
  disabled,
  onConfirm,
  className,
  children,
}: {
  label: string;
  question: string;
  confirm?: string;
  disabled?: boolean;
  onConfirm: () => void;
  className: string;
  children: ReactNode;
}) {
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <button type="button" aria-label={label} title={label} disabled={disabled} onClick={() => setAsking(true)} className={className}>
        {children}
      </button>
    );
  }
  return (
    <span role="group" aria-label={question} className="flex flex-wrap items-center justify-end gap-1.5">
      <span className="text-[11px] text-[var(--fg-muted)]">{question}</span>
      <button
        type="button"
        autoFocus
        onClick={() => {
          setAsking(false);
          onConfirm();
        }}
        className="rounded-lg bg-[var(--danger)] px-2.5 py-1 text-[11px] font-semibold text-[var(--danger-fg)] hover:brightness-110"
      >
        {confirm}
      </button>
      {/* Last, so a double click on the first button lands here. */}
      <button
        type="button"
        data-escape
        onClick={() => setAsking(false)}
        className="rounded-lg px-2.5 py-1 text-[11px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
      >
        Cancel
      </button>
    </span>
  );
}

export function Segmented<T extends string | number>({
  label,
  value,
  options,
  disabled,
  onChange,
}: {
  label: string;
  value: T;
  options: ReadonlyArray<readonly [T, string]>;
  disabled?: boolean;
  onChange: (value: T) => void;
}) {
  const selected = Math.max(0, options.findIndex(([id]) => value === id));
  return (
    <div role="radiogroup" aria-label={label} className="nb-segmented-glass inline-flex items-center gap-0.5 rounded-[9px] p-0.5">
      {options.map(([id, text], index) => (
        <button
          key={id}
          type="button"
          role="radio"
          aria-checked={value === id}
          tabIndex={index === selected ? 0 : -1}
          onKeyDown={(event) => {
            if (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
            const count = options.length;
            let next: number;
            switch (event.key) {
              case "Home": next = 0; break;
              case "End": next = count - 1; break;
              case "ArrowLeft":
              case "ArrowUp": next = (index + count - 1) % count; break;
              case "ArrowRight":
              case "ArrowDown": next = (index + 1) % count; break;
              default: return;
            }
            event.preventDefault();
            event.stopPropagation();
            const button = event.currentTarget.parentElement?.querySelectorAll("button")[next];
            button?.focus();
            if (next !== selected) button?.click();
          }}
          disabled={disabled}
          onClick={() => onChange(id)}
          className={`rounded-[7px] px-2.5 py-1.5 text-xs font-medium tabular-nums transition-colors focus-visible:outline-2 focus-visible:outline-[var(--accent)] touch:min-h-11 ${
            value === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-subtle)] hover:text-[var(--fg)]"
          }`}
        >
          {text}
        </button>
      ))}
    </div>
  );
}

/** What is waiting, in words: "NB Code 0.9.0, 2 tool updates". Empty when nothing is. */
export function pendingUpdatesLabel(updates?: {
  app: { update_available: boolean; latest_version: string | null };
  clis: Array<{ installed: boolean; update_available: boolean }>;
  model_offers: Array<{ is_new?: boolean }>;
} | null): string {
  if (!updates) return "";
  const tools = updates.clis.filter((cli) => cli.installed && cli.update_available).length;
  const models = updates.model_offers.filter((offer) => offer.is_new).length;
  return [
    updates.app.update_available && `NB Code ${updates.app.latest_version}`,
    tools && `${tools} tool update${tools === 1 ? "" : "s"}`,
    models && `${models} new model${models === 1 ? "" : "s"}`,
  ]
    .filter(Boolean)
    .join(", ");
}
