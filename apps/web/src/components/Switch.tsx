import type { ButtonHTMLAttributes } from "react";

export function Switch({
  label,
  value,
  onChange,
  disabled,
  ...rest
}: {
  disabled?: boolean;
  label: string;
  value: boolean;
  onChange: (v: boolean) => void;
} & Omit<ButtonHTMLAttributes<HTMLButtonElement>, "onChange" | "value">) {
  return (
    <button
      type="button"
      disabled={disabled}
      role="switch"
      aria-label={label}
      aria-checked={value}
      onClick={() => onChange(!value)}
      {...rest}
      className={`nb-switch relative h-5 w-9 shrink-0 rounded-full transition-colors duration-200 ${
        value
          ? "bg-[var(--accent)]"
          : "bg-[var(--surface-active)] shadow-[inset_0_0_0_1px_var(--border-strong)]"
      }`}
    >
      <span
        style={{ transitionTimingFunction: "cubic-bezier(0.23, 1, 0.32, 1)" }}
        className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow-[0_1px_3px_rgba(0,0,0,0.35)] transition-[left] duration-200 ${
          value ? "left-[18px]" : "left-0.5"
        }`}
      />
    </button>
  );
}
