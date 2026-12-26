import { ChevronLeft, ChevronRight, Plus, Trash2 } from "lucide-react";
import { useRef, useState } from "react";
import { errorText } from "../api";
import { chip, FIELD, LABEL, PRIMARY } from "../components/formStyles";
import type { ActionList, EditedAction, ProjectAction } from "./actions";

interface Row extends EditedAction {
  key: number;
  more: boolean;
}

/** The name in `nb.json` for a new action: `Reset the database` becomes `reset-the-database`. */
function idFor(name: string): string {
  return name.trim().toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, "");
}

/** Changes `nb.json`. Without one, it starts from what was found in the project. */
export function ActionsForm({
  list,
  leaveRef,
  onLeave,
  onSave,
}: {
  list: ActionList;
  /** Set to what closing the dialog should do: ask first when something was changed. */
  leaveRef: { current: () => void };
  onLeave: () => void;
  onSave: (actions: EditedAction[], copy: string[]) => Promise<void>;
}) {
  const known = list.file ? list.actions : list.suggested;
  const command = (id: string) => known.find((action) => action.id === id);
  const nextKey = useRef(0);
  const toRow = (action?: ProjectAction): Row => ({
    key: nextKey.current++,
    id: action?.id ?? "",
    name: action?.name ?? "",
    command: action?.command ?? "",
    folder: action?.folder ?? "",
    url: action?.url ?? "",
    more: false,
  });
  const [setup, setSetup] = useState(command("setup")?.command ?? "");
  const [cleanup, setCleanup] = useState(command("cleanup")?.command ?? "");
  const [copy, setCopy] = useState(list.copy.join("\n"));
  const [rows, setRows] = useState(() => known.filter(({ id }) => id !== "setup" && id !== "cleanup").map(toRow));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [leaving, setLeaving] = useState(false);
  const values = JSON.stringify([setup, cleanup, copy, rows.map((row) => ({ ...row, more: false }))]);
  const unchanged = useRef(values);
  const leave = () => (values === unchanged.current ? onLeave() : setLeaving(true));
  leaveRef.current = leave;
  const patch = (key: number, next: Partial<Row>) => setRows(rows.map((row) => (row.key === key ? { ...row, ...next } : row)));

  const save = async () => {
    const filled = rows.filter((row) => row.name.trim() || row.command.trim());
    const half = filled.find((row) => !row.name.trim() || !row.command.trim());
    if (half) return setError(half.name.trim() ? `Add a command for ${half.name.trim()}.` : `Name the action that runs ${half.command.trim()}.`);
    const own = (id: "setup" | "cleanup", text: string): EditedAction[] => {
      const { name = "", folder = "", url } = command(id) ?? {};
      return text.trim() ? [{ id, name, command: text, folder, url: url ?? "" }] : [];
    };
    const named = filled.map(({ id, name, command, folder, url }) => ({ id: id || idFor(name), name, command, folder, url }));
    setBusy(true);
    setError("");
    try {
      await onSave([...own("setup", setup), ...named, ...own("cleanup", cleanup)], copy.split("\n"));
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  const hint = "text-[11px] leading-relaxed text-[var(--fg-subtle)]";
  const code = `${FIELD} h-8 font-mono touch:h-11`;
  return (
    <form
      data-actions-form="true"
      className="space-y-4 text-xs"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <p className="text-[var(--fg-muted)]">
        Saved as <span className="font-mono text-[11px]">nb.json</span> in{" "}
        {list.thread_id ? "this thread's separate copy" : "the project folder"}. Commit it to share it with everyone who works on this.
      </p>
      <fieldset className="space-y-2">
        <legend className={`${LABEL} mb-1`}>Actions</legend>
        {rows.map((row) => (
          <div key={row.key} data-edited-action={row.id || "new"} className="space-y-1.5">
            <div className="flex flex-wrap items-center gap-1.5">
              <input
                aria-label="Name"
                autoFocus={!row.id && !row.name}
                value={row.name}
                onChange={(e) => patch(row.key, { name: e.target.value })}
                placeholder="Name"
                className={`${FIELD} h-8 w-full sm:w-36 touch:h-11`}
              />
              <input
                aria-label={`Command of ${row.name || "the new action"}`}
                value={row.command}
                onChange={(e) => patch(row.key, { command: e.target.value })}
                placeholder="npm run dev"
                spellCheck={false}
                autoCapitalize="off"
                className={`${code} flex-1`}
              />
              <button
                type="button"
                aria-expanded={row.more}
                onClick={() => patch(row.key, { more: !row.more })}
                className={`${chip(false)} inline-flex items-center gap-1`}
              >
                <ChevronRight aria-hidden className={`h-3 w-3 transition-transform duration-150 ${row.more ? "rotate-90" : ""}`} /> More
              </button>
              <button
                type="button"
                aria-label={`Remove ${row.name || "the new action"}`}
                title="Remove"
                onClick={() => setRows(rows.filter((other) => other.key !== row.key))}
                className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:w-11"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </div>
            {row.more && (
              <div className="nb-reveal grid gap-2 pb-1.5 sm:grid-cols-2">
                <label className="grid gap-1">
                  <span className={LABEL}>Folder</span>
                  <input value={row.folder} onChange={(e) => patch(row.key, { folder: e.target.value })} placeholder="The top of the project" spellCheck={false} autoCapitalize="off" className={code} />
                </label>
                <label className="grid gap-1">
                  <span className={LABEL}>Web address</span>
                  <input value={row.url} onChange={(e) => patch(row.key, { url: e.target.value })} placeholder="Found by itself" spellCheck={false} autoCapitalize="off" className={code} />
                </label>
              </div>
            )}
          </div>
        ))}
        <button type="button" onClick={() => setRows([...rows, toRow()])} className={`${chip(false)} inline-flex items-center gap-1`}>
          <Plus aria-hidden className="h-3.5 w-3.5" /> Add an action
        </button>
      </fieldset>
      <fieldset className="space-y-3 border-t border-[var(--border)] pt-3.5">
        <legend className="sr-only">Separate copies</legend>
        <p className="text-[var(--fg-muted)]">
          A thread can work in a separate copy of the project. This is how a new one gets ready.
        </p>
        <label className="grid gap-1">
          <span className={LABEL}>Setup</span>
          <input value={setup} onChange={(e) => setSetup(e.target.value)} placeholder="npm ci" spellCheck={false} autoCapitalize="off" className={code} />
          <span className={hint}>Runs in every new copy. The agent waits for it.</span>
        </label>
        <label className="grid gap-1">
          <span className={LABEL}>Files to bring along</span>
          <textarea value={copy} onChange={(e) => setCopy(e.target.value)} rows={2} placeholder={".env\nconfig/*.local.json"} spellCheck={false} autoCapitalize="off" className={`${FIELD} resize-y py-2 font-mono leading-relaxed`} />
          <span className={hint}>One a line. For files that Git ignores, so a copy doesn't have them.</span>
        </label>
        <label className="grid gap-1">
          <span className={LABEL}>Cleanup</span>
          <input value={cleanup} onChange={(e) => setCleanup(e.target.value)} placeholder="docker compose down" spellCheck={false} autoCapitalize="off" className={code} />
          <span className={hint}>Runs before a copy is removed.</span>
        </label>
      </fieldset>
      {error && <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">{error}</p>}
      {leaving ? (
        <div role="group" aria-label="Discard your changes?" className="flex flex-wrap items-center justify-end gap-2">
          <span className="flex-1 text-[var(--fg-muted)]">Discard your changes?</span>
          <button type="button" onClick={onLeave} className="h-8 rounded-lg bg-[var(--danger)] px-3 font-semibold text-[var(--danger-fg)] hover:brightness-110 touch:min-h-11">
            Discard
          </button>
          <button type="button" data-escape autoFocus onClick={() => setLeaving(false)} className={chip(false)}>Keep editing</button>
        </div>
      ) : (
        <div className="flex items-center justify-between gap-2">
          <button type="button" onClick={leave} className={`${chip(false)} inline-flex items-center gap-1`}>
            <ChevronLeft aria-hidden className="h-3.5 w-3.5" /> Back
          </button>
          <button type="submit" disabled={busy} className={PRIMARY}>{busy ? "Saving…" : "Save"}</button>
        </div>
      )}
    </form>
  );
}
