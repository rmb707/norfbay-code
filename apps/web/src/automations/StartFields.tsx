import { Plus, X } from "lucide-react";
import { DAY_NAMES, INTERVAL_UNITS, type IntervalUnit, toggleDay } from "../automationSchedule";
import { chip, FIELD, LABEL } from "../components/formStyles";
import { Switch } from "../components/Switch";
import { Tooltip } from "../components/Tooltip";
import { STARTS, type Starts } from "./automations";

const HINT = "text-[11px] leading-relaxed text-[var(--fg-subtle)]";
const RESULTS = [["ok", "It finishes"], ["failed", "It fails"], ["any", "Either"]] as const;

/** What starts an automation: the clock, or something that happens. */
export function StartFields({
  starts,
  onChange,
  clock,
  others,
  isNew,
}: {
  starts: Starts;
  onChange: (next: Starts) => void;
  /** Says so when the clock isn't the reader's. */
  clock: string;
  /** The automations this one can wait for. */
  others: { id: string; title: string }[];
  isNew: boolean;
}) {
  const { kind } = starts;
  const put = <K extends "daily" | "webhook" | "pull_request" | "issue" | "check_failed" | "after" | "interval">(key: K, next: Partial<Starts[K]>) =>
    onChange({ ...starts, [key]: { ...starts[key], ...next } });
  const choice = (label: string, on: boolean, flip: () => void) => (
    <button key={label} type="button" aria-pressed={on} onClick={flip} className={chip(on)}>
      {label}
    </button>
  );
  const everyone = (key: "pull_request" | "issue" | "check_failed", hint: string) => (
    <div className="flex items-start justify-between gap-4">
      <div>
        <p className="text-[var(--fg)]">Also from people who can't write to the repository</p>
        <p className={HINT}>{hint}</p>
      </div>
      <Switch label="Also from people who can't write to the repository" value={starts[key].everyone} onChange={(everyone) => put(key, { everyone })} />
    </div>
  );
  const { webhook } = starts;
  const condition = (at: number, next: Partial<(typeof webhook.only_when)[number]>) =>
    put("webhook", { only_when: webhook.only_when.map((it, i) => (i === at ? { ...it, ...next } : it)) });

  return (
    <div className="space-y-2.5">
      <label className="grid gap-1">
        <span className={LABEL}>Starts</span>
        <select value={kind} onChange={(e) => onChange({ ...starts, kind: e.target.value as Starts["kind"] })} className={`${FIELD} h-8 touch:h-11`}>
          {STARTS.map(([group, kinds]) => (
            <optgroup key={group} label={group}>
              {kinds.map(([kind, label]) => (
                <option key={kind} value={kind}>
                  {label}
                </option>
              ))}
            </optgroup>
          ))}
        </select>
      </label>

      {kind === "daily" && (
        <>
          <div className="flex flex-wrap items-center gap-1.5">
            <input type="time" aria-label="Time" value={starts.daily.time} onChange={(e) => put("daily", { time: e.target.value })} className={`${FIELD} h-8 touch:h-11`} />
            {DAY_NAMES.map((name, day) =>
              choice(name, !starts.daily.days.length || starts.daily.days.includes(day), () => put("daily", { days: toggleDay(starts.daily.days, day) })),
            )}
          </div>
          {clock && <p className={HINT}>{clock}</p>}
        </>
      )}

      {kind === "interval" && (
        <div className="flex items-center gap-1.5">
          <span className="text-[var(--fg-muted)]">Every</span>
          <input
            type="number"
            min={1}
            aria-label="Interval"
            value={starts.interval.amount}
            onChange={(e) => put("interval", { amount: e.target.value })}
            className={`${FIELD} h-8 w-20 touch:h-11`}
          />
          <select
            aria-label="Interval unit"
            value={starts.interval.unit}
            onChange={(e) => put("interval", { unit: e.target.value as IntervalUnit })}
            className={`${FIELD} h-8 touch:h-11`}
          >
            {INTERVAL_UNITS.map((unit) => (
              <option key={unit} value={unit}>
                {unit}
              </option>
            ))}
          </select>
        </div>
      )}

      {kind === "pull_request" && (
        <>
          <div role="group" aria-label="What happens to it" className="flex flex-wrap gap-1.5">
            {choice("It's opened", starts.pull_request.opened, () => put("pull_request", { opened: !starts.pull_request.opened }))}
            {choice("It gets new commits", starts.pull_request.new_commits, () => put("pull_request", { new_commits: !starts.pull_request.new_commits }))}
          </div>
          <p className={HINT}>
            A draft counts once it's ready for review. What the automation pushes itself doesn't count. NB Code looks about once a minute.
          </p>
          {everyone("pull_request", "Then anyone can start this agent and decide what it reads. Leave it off if the agent could do harm.")}
        </>
      )}

      {kind === "issue" && (
        <>
          <div role="group" aria-label="What happens to it" className="flex flex-wrap gap-1.5">
            {choice("It's opened", starts.issue.opened, () => put("issue", { opened: !starts.issue.opened }))}
            {choice("Its text or labels change", starts.issue.changed, () => put("issue", { changed: !starts.issue.changed }))}
          </div>
          <p className={HINT}>Comments don't count. NB Code looks about once a minute.</p>
          {everyone("issue", "Then anyone can start this agent and decide what it reads. Leave it off if the agent could do harm.")}
        </>
      )}

      {kind === "check_failed" && (
        <>
          <div role="group" aria-label="Whose checks" className="flex flex-wrap gap-1.5">
            {choice("Of a pull request", starts.check_failed.pull_requests, () => put("check_failed", { pull_requests: !starts.check_failed.pull_requests }))}
            {choice("Of the main branch", starts.check_failed.main_branch, () => put("check_failed", { main_branch: !starts.check_failed.main_branch }))}
          </div>
          <p className={HINT}>Once for each commit. The agent gets the end of the log.</p>
          {starts.check_failed.pull_requests && everyone("check_failed", "Then anyone can start this agent and decide what it reads. Leave it off if the agent could do harm.")}
        </>
      )}

      {kind === "files" && (
        <label className="grid gap-1">
          <span className={LABEL}>Which files</span>
          <textarea
            rows={2}
            value={starts.files}
            onChange={(e) => onChange({ ...starts, files: e.target.value })}
            placeholder={"src/**/*.ts\ndocs/*.md"}
            spellCheck={false}
            className={`${FIELD} resize-y py-2 font-mono leading-relaxed`}
          />
          <span className={HINT}>
            One on each line. It starts when nobody has written to them for a moment. Its own changes don't count, nor do those of other automations that start with files.
          </span>
        </label>
      )}

      {kind === "after" &&
        (others.length ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <select
              aria-label="The other automation"
              value={starts.after.automation_id}
              onChange={(e) => put("after", { automation_id: e.target.value })}
              className={`${FIELD} h-8 flex-1 basis-44 touch:h-11`}
            >
              <option value="">Choose an automation</option>
              {others.map((it) => (
                <option key={it.id} value={it.id}>
                  {it.title}
                </option>
              ))}
            </select>
            {RESULTS.map(([result, label]) => choice(label, starts.after.result === result, () => put("after", { result })))}
          </div>
        ) : (
          <p className={HINT}>There is no other automation yet. Create that one first.</p>
        ))}

      {kind === "webhook" && (
        <>
          <p className={HINT}>
            {isNew ? "It gets a secret address when you create it. " : "Its secret address is in the list of automations. "}
            Whoever knows that address can start it, and what they send reaches the agent as a quote.
          </p>
          <div className="flex items-start justify-between gap-4">
            <div>
              <p className="text-[var(--fg)]">Only accept signed requests</p>
              <p className={HINT}>GitHub, GitLab and Gitea can sign with the secret that comes with the address. Turn it off for a service that can't.</p>
            </div>
            <Switch label="Only accept signed requests" value={webhook.signed} onChange={(signed) => put("webhook", { signed })} />
          </div>
          {webhook.only_when.map((it, i) => (
            <div key={i} role="group" aria-label={`Condition ${i + 1}`} className="flex flex-wrap items-center gap-1.5">
              <span className="w-16 shrink-0 text-[var(--fg-muted)] max-sm:w-full">{i ? "and" : "Only when"}</span>
              <input
                aria-label="Field"
                value={it.field}
                onChange={(e) => condition(i, { field: e.target.value })}
                placeholder="issue.state"
                spellCheck={false}
                className={`${FIELD} h-8 flex-[3] font-mono touch:h-11`}
              />
              <span className="text-[var(--fg-muted)]">is</span>
              <input
                aria-label="Value"
                value={it.is}
                onChange={(e) => condition(i, { is: e.target.value })}
                placeholder="open"
                spellCheck={false}
                className={`${FIELD} h-8 flex-[2] font-mono touch:h-11`}
              />
              <Tooltip label="Remove this condition">
                <button
                  type="button"
                  aria-label={`Remove condition ${i + 1}`}
                  onClick={() => put("webhook", { only_when: webhook.only_when.filter((_, at) => at !== i) })}
                  className="nb-tool-btn"
                >
                  <X aria-hidden className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            </div>
          ))}
          <button
            type="button"
            onClick={() => put("webhook", { only_when: [...webhook.only_when, { field: "", is: "" }] })}
            className={`${chip(false)} -ml-2.5 inline-flex items-center gap-1`}
          >
            <Plus aria-hidden className="h-3.5 w-3.5" /> Add a condition
          </button>
        </>
      )}
    </div>
  );
}
