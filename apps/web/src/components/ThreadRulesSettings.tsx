import { useEffect, useState } from "react";
import { api, errorText, type ThreadRules, type ThreadRulesState } from "../api";
import { ruleRunText } from "../threadRules";
import { SettingsGroup, SettingsRow } from "./SettingsRows";
import { relTime } from "./SidebarThread";
import { Switch } from "./Switch";

export const THREAD_RULES: Array<[keyof ThreadRules, string, string]> = [
  ["name_threads", "Name threads", "After their first reply, with the smallest model you have set up. A name you chose stays"],
  ["settle_after_days", "Settle finished threads", "Once nobody has used them for a while. Pinned and unread ones stay"],
  ["tidy_worktrees", "Remove unused separate copies", "A day after their thread is settled, if everything in them is committed. The branch stays, and your next message brings the folder back"],
];
const DAYS = [3, 7, 14, 30, 90];
const RUNS_SHOWN = 5;

/** What NB Code does with threads by itself, and what it did lately. */
export function ThreadRulesSettings({ fieldClass }: { fieldClass: string }) {
  const [state, setState] = useState<ThreadRulesState | null>(null);
  const [error, setError] = useState("");
  const load = () => api.threadRules().then(setState, (e) => setError(errorText(e)));
  useEffect(() => void load(), []);

  const save = async (changes: Partial<ThreadRules>) => {
    if (!state) return;
    setState({ ...state, rules: { ...state.rules, ...changes } });
    setError("");
    try {
      setState(await api.saveThreadRules(changes));
    } catch (e) {
      setState(state);
      setError(`Not saved: ${errorText(e)}`);
    }
  };

  return (
    <SettingsGroup title="Threads" hint={error ? <span role="alert" className="text-[var(--danger)]">{error}</span> : undefined}>
      {THREAD_RULES.map(([key, label, hint]) => (
        <SettingsRow key={key} label={label} hint={hint}>
          {!state ? null : key === "settle_after_days" ? (
            <select
              aria-label={label}
              data-settle-after="true"
              value={state.rules.settle_after_days ?? 0}
              onChange={(e) => void save({ settle_after_days: Number(e.target.value) || null })}
              className={`${fieldClass} tabular-nums`}
            >
              <option value={0}>Never</option>
              {[...new Set([...DAYS, state.rules.settle_after_days ?? DAYS[0]])].sort((a, b) => a - b).map((days) => (
                <option key={days} value={days}>After {days} {days === 1 ? "day" : "days"}</option>
              ))}
            </select>
          ) : (
            <Switch label={label} value={Boolean(state.rules[key])} onChange={(on) => void save({ [key]: on })} />
          )}
        </SettingsRow>
      ))}
      {state?.runs.slice(0, RUNS_SHOWN).map((run) => (
        <div key={run.id} data-rule-run={run.rule} className="flex min-h-10 items-center gap-3 px-3.5 py-2 text-[11.5px] text-[var(--fg-muted)]">
          <span className="min-w-0 flex-1" title={run.threads.map(([, title]) => title).join("\n")}>{ruleRunText(run)}</span>
          <time dateTime={run.at} className="shrink-0 tabular-nums text-[11px] text-[var(--fg-subtle)]">{relTime(Date.parse(run.at), Date.now())}</time>
          {run.rule === "settled" && (
            <button
              type="button"
              onClick={() => void api.undoRuleRun(run.id).then(load, (e) => setError(`Could not undo it: ${errorText(e)}`))}
              className="nb-inline-target shrink-0 rounded px-1 font-medium text-[var(--accent)] hover:underline touch:py-3"
            >
              Undo
            </button>
          )}
        </div>
      ))}
    </SettingsGroup>
  );
}
