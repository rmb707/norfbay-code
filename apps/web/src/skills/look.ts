const BUTTON =
  "inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg px-2.5 text-xs font-medium touch:h-11 motion-safe:transition-transform motion-safe:active:scale-[0.98] disabled:opacity-50";
export const SECONDARY = `${BUTTON} border border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]`;
export const PRIMARY = `${BUTTON} bg-[var(--accent)] text-[var(--accent-fg)] hover:opacity-90`;
export const FIELD =
  "h-8 min-w-0 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] touch:h-11";
