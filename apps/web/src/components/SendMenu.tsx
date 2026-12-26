import {
  Bot,
  ChevronDown,
  Clock3,
  Columns2,
  Navigation2,
  Send,
  Square,
  type LucideIcon,
} from "lucide-react";
import { useMenu } from "../hooks/useMenu";
import { KEYS, keysHere } from "../shortcuts";

export interface SendMenuProps {
  streaming: boolean;
  hasDraft: boolean;
  queuedCount: number;
  onSend: () => void;
  onQueue: () => void;
  onSubagent?: () => void;
  onStopAndSend?: () => void;
  onCompare?: () => void;
  /** Ends the running turn, while Send has the place of the Stop button. */
  onStop?: () => void;
  /** Part of the button beside it, in its colour. That one is quiet while there is nothing to send. */
  joined?: "send" | "side" | "quiet";
}

interface Item {
  id: string;
  label: string;
  icon: LucideIcon;
  keys?: string;
  disabled?: boolean;
  danger?: boolean;
  run: () => void;
}

/** The other ways to send what is in the message box. */
export function SendMenu({
  streaming,
  hasDraft,
  queuedCount,
  onSend,
  onQueue,
  onSubagent,
  onStopAndSend,
  onCompare,
  onStop,
  joined,
}: SendMenuProps) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();

  const items: Item[] = [
    {
      id: "send",
      label: streaming ? "Steer the running turn" : "Send",
      icon: streaming ? Navigation2 : Send,
      keys: keysHere("↵"),
      disabled: !hasDraft,
      run: onSend,
    },
  ];
  if (onStop) items.push({ id: "stop", label: "Stop", icon: Square, danger: true, run: onStop });
  if (streaming && onStopAndSend) {
    items.push({
      id: "stop-and-send",
      label: hasDraft ? "Stop & send" : "Stop & send queued",
      icon: Square,
      disabled: !hasDraft && queuedCount === 0,
      danger: true,
      run: onStopAndSend,
    });
  }
  if (streaming) {
    items.push({
      id: "queue",
      label: "Queue for after this turn",
      icon: Clock3,
      keys: KEYS.queue,
      disabled: !hasDraft,
      run: onQueue,
    });
  }
  if (onSubagent) {
    items.push({
      id: "subagent",
      label: "Give to an agent",
      icon: Bot,
      keys: KEYS.subagent,
      disabled: !hasDraft,
      run: onSubagent,
    });
  }
  if (onCompare) {
    items.push({
      id: "compare",
      label: "Compare models…",
      icon: Columns2,
      disabled: !hasDraft,
      run: onCompare,
    });
  }

  return (
    <div ref={wrapRef} className={`relative shrink-0 ${joined ? "ml-1" : ""}`}>
      <button
        ref={triggerRef}
        type="button"
        data-send-menu-btn="true"
        aria-label="More ways to send"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className={
          joined
            ? `flex h-8 w-7 items-center justify-center rounded-l-full pl-0.5 transition touch:h-11 touch:w-10 ${{
                send: "border-r border-black/20 bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110",
                side: "border-r border-black/20 bg-[var(--status-input)] text-[var(--status-input-fg)] hover:brightness-110",
                quiet: "border border-r-0 border-[var(--border)] bg-[var(--surface-active)] text-[var(--fg-muted)] hover:text-[var(--fg)]",
              }[joined]}`
            : `nb-composer-icon ${open ? "nb-composer-pick-open" : ""}`
        }
      >
        <ChevronDown strokeWidth={2.5} className={`size-4 transition-transform ${open ? "rotate-180" : ""}`} />
      </button>
      {open && (
        <div
          ref={menuRef}
          role="menu"
          aria-label="Ways to send"
          className="nb-pop nb-glass-popover absolute right-0 bottom-full z-50 mb-2 w-max min-w-[248px] rounded-2xl p-1.5 text-xs text-[var(--fg)]"
        >
          {items.map(({ id, label, icon: Icon, keys, disabled, danger, run }) => (
            <button
              key={id}
              type="button"
              role="menuitem"
              data-send-option={id}
              disabled={disabled}
              onClick={() => {
                setOpen(false);
                run();
              }}
              className={`flex w-full items-center gap-2.5 rounded-xl px-2.5 py-2 text-left font-medium transition-colors hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] disabled:opacity-40 disabled:hover:bg-transparent ${
                danger ? "text-[var(--danger)]" : ""
              }`}
            >
              <Icon className="h-3.5 w-3.5 shrink-0 opacity-80" />
              <span className="flex-1 whitespace-nowrap">{label}</span>
              {keys && (
                <kbd className="touch:hidden shrink-0 pl-3 tabular-nums text-[10px] font-normal text-[var(--fg-subtle)]">
                  {keys}
                </kbd>
              )}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
