import { useState } from "react";
import { ChevronDown, Laptop, Monitor, Settings2, Star } from "lucide-react";
import type { Machine } from "../machines";
import { MenuDivider, MenuItem, RowMenu, type MenuAnchor } from "./RowMenu";
import { Tooltip } from "./Tooltip";

export interface ThreadHostChoice {
  machines: Machine[];
  /** The computer this thread works on, and the one new threads start on. */
  current: string;
  usual: string;
  onChoose: (host: string) => void;
  onMakeUsual: (host: string) => void;
  onManage: () => void;
}

const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

export function hostName(machines: Machine[], host: string): string {
  return machines.find((machine) => same(machine.id, host))?.label ?? host;
}

export function ThreadHostMenu({ machines, current, usual, onChoose, onMakeUsual, onManage, anchor, onClose }: ThreadHostChoice & { anchor: MenuAnchor; onClose: () => void }) {
  return (
    <RowMenu anchor={anchor} label="Works on" className="w-64" onClose={onClose} data-thread-host-popover="true">
      <div className="px-2.5 py-1 text-[11px] font-semibold text-[var(--fg-subtle)]">This thread works on</div>
      {machines
        .filter((machine) => machine.isLocal || machine.online || same(machine.id, current) || same(machine.id, usual))
        .map((machine) => {
          const isUsual = same(machine.id, usual);
          const about = [machine.os, !machine.online && "Offline", isUsual && "New threads start here"].filter(Boolean).join(" · ");
          return (
            <div key={machine.id} className="flex items-center gap-0.5">
              <MenuItem
                icon={machine.isLocal ? Laptop : Monitor}
                checked={same(machine.id, current)}
                hint={about}
                data-switch-thread-host={machine.id}
                onSelect={() => onChoose(machine.id)}
              >
                <span className="truncate">{machine.label}</span>
              </MenuItem>
              {!isUsual && (
                <Tooltip label={`Start new threads on ${machine.label}`} side="right">
                  <button
                    type="button"
                    data-make-default-host={machine.id}
                    onClick={() => onMakeUsual(machine.id)}
                    className="shrink-0 rounded-md p-1.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                  >
                    <Star className="h-3 w-3" />
                  </button>
                </Tooltip>
              )}
            </div>
          );
        })}
      <MenuDivider />
      <MenuItem icon={Settings2} onSelect={onManage}>Your computers…</MenuItem>
    </RowMenu>
  );
}

/** Says in the header that a thread works on another computer. */
export function ThreadHostChip(choice: ThreadHostChoice) {
  const [button, setButton] = useState<HTMLElement | null>(null);
  const name = hostName(choice.machines, choice.current);
  return (
    <>
      <Tooltip label={`Works on ${name}`} side="bottom" disabled={button !== null}>
        <button
          type="button"
          data-thread-host-picker="true"
          aria-haspopup="menu"
          aria-expanded={button !== null}
          onClick={(e) => setButton(button ? null : e.currentTarget)}
          className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent-soft)] px-2 py-0.5 text-[11px] text-[var(--accent)] transition hover:brightness-110 active:scale-95"
        >
          <Monitor className="h-3 w-3 shrink-0" />
          <span className="nb-h-hide-780 max-w-28 truncate">{name}</span>
          <ChevronDown aria-hidden className="h-2.5 w-2.5 opacity-60" />
        </button>
      </Tooltip>
      {button && <ThreadHostMenu {...choice} anchor={{ button, align: "left" }} onClose={() => setButton(null)} />}
    </>
  );
}
