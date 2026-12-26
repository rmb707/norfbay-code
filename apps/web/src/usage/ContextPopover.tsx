import { Loader2, Minimize2, RotateCw, X } from "lucide-react";
import { Switch } from "../components/Switch";
import { windowLabel } from "../contextWindows";
import { percent, tokens } from "./format";
import { ACTION, Headline, Meter, POPOVER, SECTION } from "./Meter";

export interface ContextFill {
  /** Tokens of the model's window that its latest call used. 0 before anything is measured. */
  used: number;
  size: number;
  instructions: number;
  cached: number;
  color: string;
}

interface Props {
  fill: ContextFill;
  /** The model's whole window, when `fill.size` is the point where the agent sums up older messages. */
  largerWindow?: number;
  offersMore: boolean;
  makesOwnRoom: boolean;
  keepsSizeToItself: boolean;
  compacting: boolean;
  compactPending?: boolean;
  autoCompact?: boolean;
  autoCompactPercent?: number;
  onCompact?: () => void;
  onCancelCompact?: () => void;
  onToggleAutoCompact?: (on: boolean) => void;
  onStartFresh?: () => void;
}

/** What fills the model's window, what happens when it is full, and the two ways to make room before that. */
export function ContextPopover({
  fill,
  largerWindow,
  offersMore,
  makesOwnRoom,
  keepsSizeToItself,
  compacting,
  compactPending = false,
  autoCompact = true,
  autoCompactPercent = 80,
  onCompact,
  onCancelCompact,
  onToggleAutoCompact,
  onStartFresh,
}: Props) {
  const { used, size, instructions, cached, color } = fill;
  const pct = Math.max(50, Math.min(90, Math.round(autoCompactPercent)));
  const makesRoom = autoCompact
    ? largerWindow
      ? `NB Code compacts at ${pct}% after a reply. At ${windowLabel(size)} tokens, the agent sums up older messages by itself and goes on.${offersMore ? ` The model has room for ${windowLabel(largerWindow)}: to use all of it, pick that context in the model menu.` : ""}`
      : makesOwnRoom
        ? `At ${pct}%, NB Code compacts older messages after a reply. You still see all of them.`
        : `At ${pct}%, or after 160 messages, NB Code sums up older ones for the model. You still see all of them.`
    : largerWindow
      ? `Automatic compaction is off in NB Code. At ${windowLabel(size)} tokens, the agent may still sum up older messages on its own.${offersMore ? ` The model has room for ${windowLabel(largerWindow)}: to use all of it, pick that context in the model menu.` : ""}`
      : makesOwnRoom
        ? "Automatic compaction is off in NB Code. The agent may still make room on its own when full."
        : "Automatic compaction is off. Use Compact now or Start fresh to make room.";
  const of = (n: number) => (n / size) * 100;
  const rows = [
    { label: "Conversation", count: used - instructions, color },
    { label: "Instructions and notes", count: instructions, color: "var(--accent)" },
    { label: "Free", count: Math.max(0, size - used), color: "var(--surface-active)" },
  ];
  const hasFooter = Boolean(onStartFresh || (onCompact && used > 0) || compactPending || onToggleAutoCompact);
  return (
    <div id="nb-context-breakdown-popover" role="region" aria-label="Context" data-context-popover="true" className={POPOVER}>
      <div className={SECTION}>
        {used > 0 ? (
          <>
            <Headline value={percent(of(used))} says="of the context is full" aside={`${tokens(used)} of ${windowLabel(size)} tokens`} />
            <Meter thick parts={[{ width: of(used - instructions), color }, { width: of(instructions), color: "var(--accent)" }]} />
            <dl className="space-y-1.5 pt-0.5 tabular-nums">
              {rows.map(({ label, count, color }) => (
                <div key={label} className="flex items-center gap-2">
                  <span aria-hidden="true" className="size-2 shrink-0 rounded-full ring-1 ring-[var(--border-strong)]" style={{ background: color }} />
                  <dt className="flex-1 text-[var(--fg-muted)]">{label}</dt>
                  <dd>{tokens(count)}</dd>
                </div>
              ))}
            </dl>
            {cached > 0 && (
              <p className="text-[11px] tabular-nums text-[var(--fg-subtle)]">
                {percent((cached / used) * 100)} was reused from the last message, which is faster and cheaper.
              </p>
            )}
          </>
        ) : (
          <>
            <Headline value={windowLabel(size)} says="tokens of room" />
            <p className="text-[var(--fg-muted)]">This is how much the model can keep in mind at once. {keepsSizeToItself ? "This agent doesn't say how full it is." : "How full it is shows after the next reply."}</p>
          </>
        )}
      </div>
      {hasFooter && (
        <div className={SECTION}>
          {(used > 0 || keepsSizeToItself || !autoCompact) && <p className="text-[var(--fg-muted)]">{makesRoom}</p>}
          <div className="-mx-2 flex flex-wrap items-center gap-1">
            {compactPending ? (
              <button type="button" data-popover-compact-cancel="true" onClick={onCancelCompact} className={ACTION}>
                <X className="size-3.5" />
                Compacts when this reply ends · Cancel
              </button>
            ) : (
              onCompact &&
              used > 0 && (
                <button type="button" data-popover-compact="true" disabled={compacting} onClick={onCompact} className={ACTION}>
                  {compacting ? <Loader2 className="size-3.5 animate-spin" /> : <Minimize2 className="size-3.5" />}
                  {compacting ? "Compacting…" : "Compact now"}
                </button>
              )
            )}
            {onStartFresh && (
              <button type="button" data-popover-rollover="true" onClick={onStartFresh} className={ACTION}>
                <RotateCw className="size-3.5" />
                Start fresh
              </button>
            )}
            {onToggleAutoCompact && (
              <label className="ml-auto flex items-center gap-2 px-2 py-1 text-[11.5px] text-[var(--fg-muted)]">
                <span>Compact automatically</span>
                <Switch
                  label="Compact automatically"
                  value={autoCompact}
                  onChange={onToggleAutoCompact}
                  data-popover-auto-compact="true"
                />
              </label>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
