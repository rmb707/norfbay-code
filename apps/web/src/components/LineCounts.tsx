/** How many lines came and went. Nothing for a side that has none. */
export function LineCounts({ added, removed, className = "" }: { added: number; removed: number; className?: string }) {
  if (!added && !removed) return null;
  return (
    <span className={`inline-flex shrink-0 gap-1 tabular-nums ${className}`}>
      {added > 0 && <span className="text-[var(--success)]">+{added.toLocaleString()}</span>}
      {removed > 0 && <span className="text-[var(--danger)]">−{removed.toLocaleString()}</span>}
    </span>
  );
}
