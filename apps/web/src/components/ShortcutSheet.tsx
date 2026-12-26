import { FIXED } from "../keyboard/fixed";
import { COMMANDS, keysHere, keysOf, shown, useShortcuts } from "../keyboard/keys";
import { Modal } from "./Modal";

const GROUPS = [...new Set(COMMANDS.map((command) => command.group))];

export function ShortcutSheet({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  useShortcuts();
  const rows = [
    ...COMMANDS.map((command) => ({ group: command.group, label: command.label, keys: keysOf(command).map(shown).join(" or ") })).filter((row) => row.keys),
    ...FIXED.map((row) => ({ ...row, keys: keysHere(row.keys) })),
  ];
  return (
    <Modal title="Keyboard shortcuts" onClose={onClose} wide>
      <div data-shortcut-sheet="true" className="gap-x-8 sm:columns-2">
        {GROUPS.map((group) => (
          <section key={group} className="mb-5 break-inside-avoid">
            <h3 className="mb-1.5 text-[11px] font-semibold text-[var(--fg-subtle)]">{group}</h3>
            <dl className="space-y-1">
              {rows.filter((row) => row.group === group).map((row) => (
                <div key={row.label} className="flex items-baseline justify-between gap-4 text-xs">
                  <dt className="text-[var(--fg-muted)]">{row.label}</dt>
                  <dd className="shrink-0 tabular-nums text-[11px] text-[var(--fg)]">{row.keys}</dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>
      <button type="button" onClick={onChange} className="mt-1 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg)] hover:bg-[var(--surface-hover)]">
        Change shortcuts
      </button>
    </Modal>
  );
}
