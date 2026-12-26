/** A checkbox with its words beside it. */
export function Toggle({ checked, onChange, label, hint }: { checked: boolean; onChange: (on: boolean) => void; label: string; hint?: string }) {
  return (
    <label className="flex cursor-pointer items-start gap-2 text-[12px] text-[var(--fg)] touch:min-h-11 touch:items-center">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} className="mt-0.5 touch:mt-0" />
      <span>
        {label}
        {hint && <span className="block text-[11px] text-[var(--fg-subtle)]">{hint}</span>}
      </span>
    </label>
  );
}
