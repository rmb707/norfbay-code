import { KEYS } from "../shortcuts";
import { Tooltip } from "./Tooltip";

export function NorfBayMonogram({ className = "h-4 w-6" }: { className?: string }) {
  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="-24 -24 440 295"
      role="img"
      aria-label="NorfBay"
      className={className}
    >
      <path
        fill="currentColor"
        fillRule="evenodd"
        d="M24 -0.2Q25.5 -1.5 27.5 -0.6L49 8.8L80 10L183.5 139.5L183.5 46L168.2 30Q166.5 28 168.2 26L193.5 0Q195 -1.2 197 -0.2L219 13L351.5 13Q374.5 23 388.5 45Q390 47.5 390 51L390 90Q386.5 110 363 116Q385.5 123 391.5 142L391.5 194Q388.5 220 352.5 239L253.5 239L253.5 188L315 188A13.5 16 0 0 0 328.5 172L328.5 159A13.5 16 0 0 0 315 143L253.5 143L253.5 102L310 102A13.5 15.5 0 0 0 323.5 86.5L323.5 75.5A13.5 15.5 0 0 0 310 60L244.5 60L244.5 239L175.7 239L85.7 121Q78.5 111 71 97.5L71 198.5L82.8 211.5Q84.6 214 82.8 216L51 246Q49 247.5 47 246L3.8 211Q1.8 209 3.8 206.5L15.5 193.5L15.5 44.5L0.7 29Q-1.3 26.5 0.7 24Z"
      />
    </svg>
  );
}

export function NBCodeLogo({
  onClick,
  compact = false,
}: {
  onClick?: () => void;
  compact?: boolean;
}) {
  return (
    <Tooltip label="Settings" hint="Themes, Profiles, Providers & Connectors" shortcut={KEYS.settings} side="bottom" tone="accent" preserveTitle>
      <button
        type="button"
        onClick={onClick}
        title={`NB Code Settings (${KEYS.settings})`}
        className="group flex items-center gap-2 rounded-xl px-1.5 py-1 text-left transition hover:bg-[var(--surface-hover)] active:scale-[0.97]"
      >
        <span
          style={{
            boxShadow:
              "0 2px 8px -2px rgba(0,0,0,0.45), inset 0 1px 0 var(--glass-highlight)",
          }}
          className="flex h-6 w-8 shrink-0 items-center justify-center rounded-[8px] border border-[var(--glass-rim)] bg-[var(--surface-elevated)] text-[var(--fg)] transition-all duration-180 group-hover:border-[var(--accent)]/55 group-hover:bg-[var(--accent-soft)] group-hover:text-[var(--accent)] group-hover:shadow-[0_0_16px_-4px_var(--accent-glow)]"
        >
          <NorfBayMonogram className="h-3.5 w-5" />
        </span>
        {!compact && (
          // Without room for both words the second one wraps out of sight.
          <span className="flex h-5 flex-wrap items-baseline gap-x-1 overflow-hidden">
            <span className="text-[13.5px] font-semibold tracking-[-0.02em] text-[var(--fg)]">NB</span>
            <span className="text-[13.5px] font-medium tracking-[-0.015em] text-[var(--fg-muted)] transition group-hover:text-[var(--fg)]">
              Code
            </span>
          </span>
        )}
      </button>
    </Tooltip>
  );
}
