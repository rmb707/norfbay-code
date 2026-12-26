import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { errorText } from "../api";
import type { AddedAgent, AgentEdit } from "../codingAgents";

export const PRIMARY = "inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-1.5 text-[12px] font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-40 touch:min-h-11";
export const SECONDARY = "inline-flex items-center justify-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[12px] font-medium hover:bg-[var(--surface-hover)] disabled:opacity-40 touch:min-h-11";
export const FIELD = "h-8 min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)] touch:h-11";

/** `value` is null for a secret one that is saved already: it is never shown again. */
type Row = { key: number; name: string; value: string | null; secret: boolean };

let keys = 0;
const rowsOf = (agent?: AddedAgent): Row[] => [
  ...Object.entries(agent?.env ?? {}).map(([name, value]) => ({ key: ++keys, name, value, secret: false })),
  ...(agent?.secrets ?? []).map((name) => ({ key: ++keys, name, value: null, secret: true })),
];

/** How an agent is started: its name, its command, and variables it wants. */
export function AgentForm({ name = "", agent, save, onSave }: { name?: string; agent?: AddedAgent; save: string; onSave: (edit: AgentEdit) => Promise<unknown> }) {
  const [title, setTitle] = useState(name);
  const [command, setCommand] = useState(agent?.command ?? "");
  const [rows, setRows] = useState(() => rowsOf(agent));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const patch = (key: number, next: Partial<Row>) => setRows((all) => all.map((row) => (row.key === key ? { ...row, ...next } : row)));

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setError("");
    try {
      const variables = rows.filter((row) => row.name.trim()).map(({ name, value, secret }) => ({ name: name.trim(), value, secret }));
      await onSave({ name: title, command, variables });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <form onSubmit={(e) => void submit(e)} className="space-y-3">
      <label className="block space-y-1">
        <span className="text-[11.5px] text-[var(--fg-muted)]">Name</span>
        <input required value={title} onChange={(e) => setTitle(e.target.value)} placeholder="My agent" className={`${FIELD} w-full`} />
      </label>
      <label className="block space-y-1">
        <span className="text-[11.5px] text-[var(--fg-muted)]">Command</span>
        <input
          required
          value={command}
          onChange={(e) => setCommand(e.target.value)}
          placeholder="my-agent acp"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          className={`${FIELD} w-full font-mono text-[11.5px]`}
        />
      </label>
      <fieldset className="space-y-1.5">
        <legend className="text-[11.5px] text-[var(--fg-muted)]">Variables</legend>
        {rows.map((row) => (
          <div key={row.key} className="flex items-center gap-1.5">
            <input
              aria-label="Variable name"
              value={row.name}
              readOnly={row.value === null}
              onChange={(e) => patch(row.key, { name: e.target.value })}
              placeholder="NAME"
              spellCheck={false}
              autoCapitalize="characters"
              className={`${FIELD} flex-1 font-mono text-[11.5px]`}
            />
            <input
              aria-label={`Value of ${row.name || "the variable"}`}
              type={/key|token|secret|password/i.test(row.name) || row.secret ? "password" : "text"}
              autoComplete="off"
              value={row.value ?? ""}
              placeholder={row.value === null ? "Saved. Type to replace it" : "Value"}
              onChange={(e) => patch(row.key, { value: e.target.value })}
              className={`${FIELD} flex-[1.4] font-mono text-[11.5px]`}
            />
            <button
              type="button"
              aria-label={`Remove ${row.name || "this variable"}`}
              title="Remove"
              onClick={() => setRows((all) => all.filter((other) => other !== row))}
              className="grid shrink-0 place-items-center rounded-lg p-1.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] touch:size-11"
            >
              <Trash2 className="size-3.5" />
            </button>
          </div>
        ))}
        <button
          type="button"
          onClick={() => setRows((all) => [...all, { key: ++keys, name: "", value: "", secret: false }])}
          className="-ml-1.5 inline-flex items-center gap-1 rounded-lg px-1.5 py-1 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11"
        >
          <Plus className="size-3.5" /> Add a variable
        </button>
      </fieldset>
      {error && <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">{error}</p>}
      <button type="submit" disabled={saving} className={PRIMARY}>{saving ? "Saving…" : save}</button>
    </form>
  );
}
