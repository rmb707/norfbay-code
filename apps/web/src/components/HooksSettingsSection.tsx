import { BellRing, ChevronRight, FlaskConical, Loader2, NotebookPen, Play, Plus, Trash2, type LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import type { HookConfig, HookEvent } from "../types";
import { Switch } from "./Switch";

const EVENTS: Array<[HookEvent, string]> = [
  ["run_started", "A run starts"],
  ["run_finished", "A run finishes"],
  ["run_failed", "A run fails"],
  ["needs_input", "A thread needs you"],
  ["lane_finished", "An agent finishes its task"],
];

/** What a command finds in its environment. */
const VARIABLES: Array<[string, string]> = [
  ["NB_EVENT", "What happened, like run_finished"],
  ["NB_DETAIL", "More about it, like the error or the question"],
  ["NB_THREAD_TITLE", "The thread’s name"],
  ["NB_THREAD_ID", "The thread’s ID"],
  ["NB_PROJECT_NAME", "The project’s name"],
  ["NB_PROJECT_PATH", "The project’s folder. For someone else’s pull request, an empty one"],
  ["NB_PROJECT_ID", "The project’s ID"],
  ["NB_OUTSIDE_COPY", "1 for someone else’s pull request, otherwise empty"],
];

/** Hooks to begin with. Each opens as a new hook that can be changed before it is saved. */
const IDEAS: Array<{ icon: LucideIcon; label: string; event: HookEvent; command: string }> = [
  { icon: BellRing, label: "Say it out loud when a thread needs you", event: "needs_input", command: 'say "$NB_THREAD_TITLE needs you"' },
  { icon: NotebookPen, label: "Keep a list of finished runs", event: "run_finished", command: 'echo "$(date): $NB_PROJECT_NAME, $NB_THREAD_TITLE" >> ~/nb-code.log' },
  { icon: FlaskConical, label: "Run the tests after every run", event: "run_finished", command: 'cd "$NB_PROJECT_PATH" && npm test' },
];

/** `key` keeps a row stable before the server has given it an id. */
type HookRow = HookConfig & { key: string };
type TestResult = { ok: boolean; text: string };

const FIELD =
  "h-8 min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]";

const toRows = (hooks: HookConfig[]): HookRow[] => hooks.map((h) => ({ ...h, key: h.id }));
const toHooks = (rows: HookRow[]): HookConfig[] => rows.map(({ key: _key, ...hook }) => hook);

/** Edits that were not saved, kept while settings are closed. */
let unsaved: HookRow[] | null = null;

/** Shell commands that run when something happens in a thread. */
export function HooksSettingsSection({ projects }: { projects: Array<{ id: string; title: string }> }) {
  const [saved, setSaved] = useState<HookConfig[] | null>(null);
  const [rows, setRows] = useState<HookRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, TestResult>>({});

  const accept = (hooks: HookConfig[]) => {
    setSaved(hooks);
    setRows(toRows(hooks));
    setError(null);
  };

  useEffect(() => {
    api
      .hooks()
      .then((res) => {
        accept(res.hooks);
        if (unsaved) setRows(unsaved);
      })
      .catch((e) => setError(errorText(e)));
  }, []);

  const patch = (key: string, next: Partial<HookConfig>) =>
    setRows((prev) => prev.map((r) => (r.key === key ? { ...r, ...next } : r)));

  const add = (start: Partial<HookConfig> = {}) =>
    setRows((prev) => [
      ...prev,
      { key: `new-${Date.now()}`, id: "", event: "run_finished", command: "", project_id: null, enabled: true, timeout_s: 30, ...start },
    ]);

  const isSaved = (row: HookRow) => {
    const { key: _key, ...hook } = row;
    const before = saved?.find((h) => h.id === hook.id);
    return !!before && JSON.stringify({ ...before }) === JSON.stringify({ ...before, ...hook });
  };
  const dirty = saved !== null && (rows.length !== saved.length || rows.some((r) => !isSaved(r)));

  useEffect(() => {
    if (saved) unsaved = dirty ? rows : null;
  }, [saved, dirty, rows]);

  const save = async () => {
    if (rows.some((r) => !r.command.trim())) {
      setError("Every hook needs a command.");
      return;
    }
    setSaving(true);
    try {
      accept((await api.saveHooks(toHooks(rows))).hooks);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  const test = async (id: string) => {
    setTestingId(id);
    try {
      const res = await api.testHook(id);
      const code = `Exit code ${res.exit_code}`;
      setResults((prev) => ({
        ...prev,
        [id]: { ok: res.ok, text: res.output.trim() ? `${code}\n${res.output.trim()}` : code },
      }));
    } catch (e) {
      setResults((prev) => ({ ...prev, [id]: { ok: false, text: errorText(e) } }));
    } finally {
      setTestingId(null);
    }
  };

  return (
    <div data-hooks-settings="true" className="space-y-4">
      <p className="text-xs leading-relaxed text-[var(--fg-muted)]">
        A hook runs a command on this computer, with your account’s access, when something happens in a thread.
      </p>
      {error && (
        <p role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] text-[var(--danger)]">
          {error}
        </p>
      )}
      {!saved && !error && <p role="status" className="text-[var(--fg-subtle)]">Loading…</p>}
      {saved && !rows.length && (
        <div className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
          {IDEAS.map(({ icon: Icon, label, event, command }) => (
            <button
              key={label}
              type="button"
              data-hook-idea={event}
              onClick={() => add({ event, command })}
              className="flex w-full items-center gap-3 px-3 py-2.5 text-left transition-colors hover:bg-[var(--surface-hover)] touch:min-h-11"
            >
              <Icon className="h-4 w-4 shrink-0 text-[var(--accent)]" />
              <span className="min-w-0 flex-1">
                <span className="block text-[13px] font-medium">{label}</span>
                <code className="block truncate font-mono text-[11px] text-[var(--fg-muted)]">{command}</code>
              </span>
              <Plus className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
            </button>
          ))}
        </div>
      )}
      {rows.map((row) => {
        const result = results[row.id];
        const ready = isSaved(row);
        return (
          <div
            key={row.key}
            data-hook-row={row.id || "new"}
            className="space-y-2 rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/70 p-3"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              <select
                aria-label="When"
                value={row.event}
                onChange={(e) => patch(row.key, { event: e.target.value as HookEvent })}
                className={`${FIELD} flex-1 basis-36`}
              >
                {EVENTS.map(([id, label]) => (
                  <option key={id} value={id}>
                    {label}
                  </option>
                ))}
              </select>
              <select
                aria-label="Project"
                value={row.project_id ?? ""}
                onChange={(e) => patch(row.key, { project_id: e.target.value || null })}
                className={`${FIELD} flex-1 basis-36`}
              >
                <option value="">Every project</option>
                {projects.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.title}
                  </option>
                ))}
              </select>
              <label className="flex items-center gap-1.5 text-[11px] text-[var(--fg-muted)]">
                Stop after
                <input
                  type="number"
                  min={1}
                  max={600}
                  value={row.timeout_s || ""}
                  onChange={(e) => patch(row.key, { timeout_s: Math.max(0, Math.round(Number(e.target.value))) })}
                  className={`${FIELD} w-16`}
                />
                s
              </label>
              <Switch
                label="Use this hook"
                value={row.enabled}
                onChange={(enabled) => patch(row.key, { enabled })}
              />
            </div>
            <div className="flex items-center gap-1.5">
              <input
                aria-label="Command"
                value={row.command}
                onChange={(e) => patch(row.key, { command: e.target.value })}
                placeholder={'echo "$NB_THREAD_TITLE" >> ~/nb-code.log'}
                spellCheck={false}
                autoCapitalize="off"
                autoCorrect="off"
                className={`${FIELD} flex-1 font-mono text-[11.5px]`}
              />
              <button
                type="button"
                disabled={!ready || testingId !== null}
                title={ready ? "Run this command now" : "Save first"}
                onClick={() => void test(row.id)}
                className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-[var(--border)] px-2.5 font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40"
              >
                {testingId === row.id ? <Loader2 className="h-3 w-3 animate-spin" /> : <Play className="h-3 w-3" />}
                Test
              </button>
              <button
                type="button"
                aria-label="Remove hook"
                title="Remove hook"
                onClick={() => setRows((prev) => prev.filter((r) => r.key !== row.key))}
                className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--danger)]"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </div>
            {result && (
              <pre
                role="status"
                className={`max-h-40 overflow-auto rounded-lg bg-[var(--bg)] px-2.5 py-2 font-mono text-[10.5px] whitespace-pre-wrap ${
                  result.ok ? "text-[var(--fg-muted)]" : "text-[var(--danger)]"
                }`}
              >
                {result.text}
              </pre>
            )}
          </div>
        );
      })}
      {saved && (
        <div className="flex items-center justify-between gap-2">
          <button
            type="button"
            data-add-hook="true"
            onClick={() => add()}
            className="inline-flex h-8 items-center gap-1 rounded-lg px-2.5 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
          >
            <Plus className="h-3.5 w-3.5" /> Add hook
          </button>
          {dirty && (
            <div className="flex items-center gap-2">
              <span className="text-[11px] text-[var(--warning)]">Not saved yet</span>
              <button
                type="button"
                onClick={() => accept(saved)}
                className="h-8 rounded-lg px-2.5 font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                Undo changes
              </button>
              <button
                type="button"
                data-save-hooks="true"
                disabled={saving}
                onClick={() => void save()}
                className="h-8 rounded-lg bg-[var(--accent)] px-4 font-semibold text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-60"
              >
                {saving ? "Saving…" : "Save"}
              </button>
            </div>
          )}
        </div>
      )}
      <details className="group text-xs text-[var(--fg-muted)]">
        <summary className="flex w-fit cursor-pointer list-none items-center gap-1 rounded-md py-1 pr-2 font-medium hover:text-[var(--fg)] touch:min-h-11 [&::-webkit-details-marker]:hidden">
          <ChevronRight className="h-3.5 w-3.5 transition-transform group-open:rotate-90" />
          What a command can use
        </summary>
        <dl className="mt-1 grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1.5 pl-[18px]">
          {VARIABLES.map(([name, about]) => (
            <div key={name} className="contents">
              <dt className="select-all font-mono text-[11px] text-[var(--fg)]">${name}</dt>
              <dd>{about}</dd>
            </div>
          ))}
        </dl>
        <p className="mt-2 pl-[18px]">
          For someone else’s pull request, and for a chat that worked in a container or on another computer, hooks start in an empty folder and
          not in its files. Otherwise they could run code that you haven’t seen.
        </p>
      </details>
    </div>
  );
}
