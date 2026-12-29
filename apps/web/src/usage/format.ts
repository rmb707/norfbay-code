export function tokens(n: number): string {
  if (n >= 1_000_000) return `${Math.round(n / 100_000) / 10}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(n >= 10_000 ? 0 : 1)}K`;
  return String(n);
}

export const clamp = (n: number | null | undefined) => (n == null || Number.isNaN(n) ? 0 : Math.max(0, Math.min(100, n)));

export const percent = (n: number | null | undefined) => `${Math.round(clamp(n))}%`;

export function money(n: number | null | undefined, currency = "USD"): string {
  if (n == null || Number.isNaN(n)) return "—";
  const digits = n >= 100 ? 0 : n >= 0.01 || n === 0 ? 2 : 4;
  return n.toLocaleString(undefined, { style: "currency", currency, minimumFractionDigits: digits, maximumFractionDigits: digits });
}

export function duration(secs: number): string {
  const s = Math.max(0, Math.round(secs));
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))}m`;
  const hours = Math.round(s / 3600);
  if (hours < 48) return `${hours}h`;
  return hours % 24 ? `${Math.floor(hours / 24)}d ${hours % 24}h` : `${hours / 24}d`;
}

/** The reset in the reader's own time zone, or as the provider wrote it when that is all there is. */
export function resetTime(utc: string | null | undefined, asWritten: string | null | undefined): string {
  if (!utc) return asWritten || "";
  return new Date(utc).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
}

/** "today at 4:00 PM", or with the day when it is another one. */
export function moment(iso: string): string {
  const at = new Date(iso);
  const sameDay = at.toDateString() === new Date().toDateString();
  const time = at.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  return sameDay ? `today at ${time}` : `${at.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" })} at ${time}`;
}

/** When what is used up can be used again: once the last of these resets came. Nothing when one of them is unknown. */
export function backAt(resets: Array<string | null | undefined>): string | undefined {
  return resets.every(Boolean) ? [...resets].sort().at(-1) ?? undefined : undefined;
}

export function ago(iso: string): string {
  const secs = (Date.now() - new Date(iso).getTime()) / 1000;
  return secs < 60 ? "just now" : `${duration(secs)} ago`;
}
