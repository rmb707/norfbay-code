/** What the fields of forms in dialogs look like. */
export const FIELD =
  "min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]";
export const LABEL = "text-[11px] font-medium text-[var(--fg-muted)]";
export const PRIMARY =
  "inline-flex h-8 shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-3 font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-60 touch:min-h-11";

export function chip(active: boolean) {
  return `h-8 rounded-lg px-2.5 text-xs font-medium transition touch:min-h-11 ${
    active
      ? "bg-[var(--accent-soft)] text-[var(--fg)] ring-1 ring-[var(--accent)]/45"
      : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
  }`;
}
