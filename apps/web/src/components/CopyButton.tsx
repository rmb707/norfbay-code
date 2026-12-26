import { useEffect, useRef, useState } from "react";
import { Check, Copy, X } from "lucide-react";

/** Puts text on the clipboard. Pages opened over plain http have no clipboard API, so those use the older command. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const field = document.createElement("textarea");
    field.value = text;
    field.style.cssText = "position:fixed;top:0;opacity:0";
    const focused = document.activeElement as HTMLElement | null;
    document.body.append(field);
    field.select();
    const ok = document.execCommand("copy");
    field.remove();
    focused?.focus();
    return ok;
  }
}

/** Copies and says whether it worked. `text` can be a function when it is costly to build. */
export function CopyButton({
  text,
  label = "Copy",
  title,
  iconOnly,
  className = "",
  ...rest
}: {
  text: string | (() => string);
  label?: string;
  title?: string;
  iconOnly?: boolean;
  className?: string;
  [data: `data-${string}`]: string;
}) {
  const [result, setResult] = useState<"copied" | "failed" | null>(null);
  const timer = useRef(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const said = result === "copied" ? "Copied" : result === "failed" ? "Couldn't copy" : label;
  return (
    <button
      type="button"
      {...rest}
      title={title ?? label}
      aria-label={iconOnly ? said : undefined}
      onClick={async () => {
        setResult((await copyText(typeof text === "string" ? text : text())) ? "copied" : "failed");
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setResult(null), 1500);
      }}
      className={className}
    >
      {result === "copied" ? (
        <Check className="h-3 w-3 shrink-0 text-[var(--success)]" />
      ) : result === "failed" ? (
        <X className="h-3 w-3 shrink-0 text-[var(--danger)]" />
      ) : (
        <Copy className="h-3 w-3 shrink-0" />
      )}
      {!iconOnly && <span aria-live="polite">{said}</span>}
    </button>
  );
}
