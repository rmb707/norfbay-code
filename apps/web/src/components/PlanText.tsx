import { useState, type KeyboardEvent } from "react";

/** What stands between two backticks is shown as code. One without a partner is only a character. */
export function CodeText({ text }: { text: string }) {
  return text.split(/`([^`\n]+)`/).map((part, i) =>
    i % 2 ? <code key={i} className="rounded bg-[var(--code-bg)] px-1 py-px font-mono text-[0.92em]">{part}</code> : part,
  );
}

/** A command as it is typed, when the agent put all of it in backticks. */
export function bareCommand(check: string): string {
  return /^`([^`]+)`$/.exec(check.trim())?.[1] ?? check;
}

interface PlanFieldProps {
  value: string;
  label: string;
  disabled: boolean;
  /** The step it belongs to. */
  step?: string;
  className: string;
  onChange: (value: string) => void;
  onLeave: () => void;
  onKeyDown?: (e: KeyboardEvent<HTMLTextAreaElement>) => void;
}

/** One line of text that wraps and grows, so that none of it is cut off. Its backticks only show while someone types in it. */
export function PlanField({ value, label, disabled, step, className, onChange, onLeave, onKeyDown }: PlanFieldProps) {
  const [typing, setTyping] = useState(false);
  // A field that is switched off loses the keyboard without a blur.
  if (disabled && typing) setTyping(false);
  const shape = `rounded-md border px-1 py-0.5 whitespace-pre-wrap [overflow-wrap:anywhere] ${className}`;
  return (
    <div className="relative min-w-0">
      {/* It gives the field its height, and is what one sees until it is clicked. Phones get larger letters to type in, as in index.css. */}
      <div aria-hidden="true" className={`${shape} border-transparent ${typing ? "invisible [@media(pointer:coarse)]:text-[length:max(16px,calc(16px*var(--nb-text,1)))]" : ""}`}>
        {typing ? value : <CodeText text={value} />}
        {"\u200b"}
      </div>
      <textarea
        rows={1}
        data-plan-field="true"
        data-plan-step-text={step}
        value={value}
        disabled={disabled}
        aria-label={label}
        onChange={(e) => onChange(e.target.value.replace(/\s*\n\s*/g, " "))}
        onFocus={() => setTyping(true)}
        onBlur={() => {
          setTyping(false);
          onLeave();
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            e.currentTarget.blur();
          } else onKeyDown?.(e);
        }}
        className={`${shape} absolute inset-0 h-full w-full resize-none overflow-hidden border-transparent bg-transparent outline-none transition-colors hover:border-[var(--border)] focus:border-[var(--accent)] ${typing ? "" : "text-transparent"}`}
      />
    </div>
  );
}
