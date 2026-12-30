import {
  ArrowLeft, Check, ChevronRight, CircleCheck, Clock3, Eye, GitMerge, ListChecks,
  Loader2, Pause, Play, Plus, Repeat2, RotateCcw, ShieldCheck, Square, Trash2, X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { loadDraft, saveDraft } from "../composer/drafts";
import type { SubagentLane } from "../types";
import { api, errorText, jsonFetch } from "../api";
import { refreshLoops } from "../openLoops";
import { formatMoment } from "../automationSchedule";
import { FIELD, LABEL, PRIMARY } from "./formStyles";
import { ConfirmButton, Segmented } from "./SettingsRows";

type Step = { title: string; command: string; depends_on: number[] };
type Draft = { goal: string; parallel: number; budget: number; interval_minutes: number; tasks: Step[] };
type Task = Step & {
  status: "waiting" | "queued" | "running" | "approval" | "review" | "blocked" | "done";
  retry_at?: string | null;
  lane_id?: string | null;
  final_check: boolean;
  finding?: boolean;
  repair?: boolean;
  attempts: number;
  evidence: string;
  files: string[];
  worker: string;
};
type Loop = Omit<Draft, "tasks"> & {
  id: string;
  project_id: string;
  status: "paused" | "running" | "blocked" | "scheduled" | "completed" | "stopped" | "budget";
  cycle: number;
  repair_mode?: "off" | "read" | "copy";
  used: number;
  next_at?: string | null;
  tasks: Task[];
  sources?: { id: string; title: string }[];
  events: { at: string; message: string; lane_id?: string | null }[];
};
type Action = "repair_copy" | "repair_read" | "repair_off" | "start" | "pause" | "stop" | "retry" | "apply" | "delete" | "renew";
type Props = { replyHost: HTMLDivElement | null; initiallyExpanded: boolean; initialId?: string; onSelect: (id: string) => void; onRefresh: () => void; onOpenSource: (id: string) => void; projectId: string; projectName: string; onOpenLane: (lane: SubagentLane) => void; onClose: () => void };

const BUTTON = "inline-flex min-h-8 items-center justify-center gap-1.5 rounded-lg px-2.5 font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50 touch:min-h-11";
const SUBTLE = "text-xs leading-relaxed text-[var(--fg-muted)]";
const STATUSES = {
  paused: "Paused", running: "Running", blocked: "Blocked", scheduled: "Scheduled", completed: "Complete",
  stopped: "Stopped", budget: "Limit reached", waiting: "Waiting", queued: "Waiting for provider", approval: "Needs approval", review: "Ready to apply", done: "Done",
};

function step(title = "", depends_on: number[] = []): Step {
  return { title, depends_on, command: "" };
}

const BLANK: Draft = { goal: "", parallel: 2, budget: 10, interval_minutes: 0, tasks: [step()] };
const EXAMPLES: Record<string, Draft> = {
  "First hour": {
    ...BLANK,
    goal: "Determine if a new player can finish the first hour on the current build. Report missing proof and the next integration steps.",
    tasks: [
      step("Compare accepted work with the playable build. Separate missing, conflicting and integrated changes."),
      step("Check the first-hour milestones against existing playtest evidence. Flag missing or stale results."),
      step("List blockers in dependency order with the evidence needed to clear each one.", [0, 1]),
    ],
  },
  "Channel health": {
    ...BLANK,
    interval_minutes: 1440,
    budget: 28,
    goal: "Check tomorrow’s publishing schedule and account health. Report gaps and owner decisions without publishing, retrying posts or changing accounts.",
    tasks: [
      step("Find missing or duplicate slots in the latest available schedule. Include its date and flag stale data."),
      step("Identify failed posts and expired sign-ins from available reports. Separate owner actions from automated fixes."),
      step("Summarize the highest priority gaps and give a safe next step for each.", [0, 1]),
    ],
  },
};

function Editor({ initial, busy, onSave, onBack, onEdit }: {
  initial: Draft; busy: boolean; onSave: (draft: Draft) => void; onBack?: () => void; onEdit: () => void;
}) {
  const [draft, setDraft] = useState(initial);
  const { goal, tasks, parallel, budget, interval_minutes: minutes } = draft;
  const repeats = minutes !== 0;
  const [editing, setEditing] = useState(false);
  function update(change: Partial<Draft>) {
    onEdit();
    setEditing(true);
    setDraft({ ...draft, ...change });
  }
  function changeStep(index: number, change: Partial<Step>) {
    update({ tasks: tasks.map((task, i) => i === index ? { ...task, ...change } : task) });
  }
  function remove(index: number) {
    update({
      tasks: tasks.filter((_, i) => i !== index).map((task) => ({
        ...task, depends_on: task.depends_on.filter((i) => i !== index).map((i) => i > index ? i - 1 : i),
      })),
    });
  }
  const hasCommands = tasks.some((task) => task.command.trim());
  const invalid = !goal.trim() || tasks.some((task) => !task.title.trim()) || (repeats && hasCommands);

  return (
    <form onSubmit={(e) => {
      e.preventDefault();
      if (!busy && !invalid) onSave({
        ...draft, goal: goal.trim(),
        tasks: tasks.map((task) => ({ ...task, title: task.title.trim(), command: task.command.trim() })),
      });
    }}>
      <fieldset disabled={busy} className="min-w-0 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Segmented label="Frequency" value={repeats ? "repeat" : "once"} options={[["once", "Run once"], ["repeat", "Repeat"]]}
            onChange={(value) => update({ interval_minutes: value === "repeat" ? 1440 : 0 })} />
          {!editing && initial === BLANK && (
            <div className="flex flex-wrap items-center gap-1">
              <span className={SUBTLE}>Try a draft</span>
              {Object.entries(EXAMPLES).map(([name, example]) => (
                <button key={name} type="button" className={BUTTON} onClick={() => { onEdit(); setDraft(example); }}>
                  {name}
                </button>
              ))}
            </div>
          )}
        </div>
        <label className="block">
          <span className={LABEL}>Goal and finish condition</span>
          <textarea data-loop-goal required maxLength={2000} value={goal} onChange={(e) => update({ goal: e.target.value })}
            className={`${FIELD} mt-1.5 block w-full resize-y py-2.5 text-[13px] leading-relaxed`} rows={3}
            placeholder="What should be true when the work is done? Include where agents can find the evidence." />
        </label>
        <div>
          <div className="mb-2 flex items-center justify-between">
            <span className="font-semibold">Tasks</span>
            <span className={SUBTLE}>{repeats ? "Read-only tasks" : "One agent per task"}</span>
          </div>
          <div className="space-y-2">
            {tasks.map((task, index) => (
              <div key={index} className="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] p-2.5">
                <div className="flex items-center gap-2">
                  <span className="w-4 text-center font-mono text-[11px] text-[var(--fg-subtle)]">{index + 1}</span>
                  <input data-loop-task className={`${FIELD} h-9 flex-1`} aria-label={`Task ${index + 1}`} required maxLength={500}
                    placeholder="Describe one assignment" value={task.title} onChange={(e) => changeStep(index, { title: e.target.value })} />
                  {tasks.length > 1 && (
                    <button type="button" className={`${BUTTON} px-1`} onClick={() => remove(index)} aria-label={`Remove task ${index + 1}`}>
                      <X size={15} />
                    </button>
                  )}
                </div>
                {index > 0 && (
                  <div className="flex flex-wrap items-center gap-1 pl-6">
                    <span className={SUBTLE}>Wait for</span>
                    {tasks.slice(0, index).map((earlier, i) => {
                      const selected = task.depends_on.includes(i);
                      return (
                        <button type="button" key={i} aria-pressed={selected} title={earlier.title}
                          aria-label={`Task ${index + 1} waits for task ${i + 1}`}
                          onClick={() => changeStep(index, { depends_on: selected ? task.depends_on.filter((n) => n !== i) : [...task.depends_on, i] })}
                          className={`size-6 rounded-md text-[11px] font-medium touch:size-8 ${selected ? "bg-[var(--accent)] text-[var(--accent-fg)]" : "border border-[var(--border-strong)] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"}`}>
                          {i + 1}
                        </button>
                      );
                    })}
                    {!task.depends_on.length && <span className={SUBTLE}>· No dependencies</span>}
                  </div>
                )}
                {(!repeats || task.command) && (
                  <details className="pl-6" open={task.command ? true : undefined}>
                    <summary className={`${SUBTLE} cursor-pointer hover:text-[var(--fg)]`}>Allow file changes with a check</summary>
                    <input className={`${FIELD} my-1.5 h-8 w-full font-mono`} aria-label={`Check command for task ${index + 1}`}
                      maxLength={300} value={task.command} placeholder="e.g. npm test" onChange={(e) => changeStep(index, { command: e.target.value })} />
                    <p className={SUBTLE}>A command lets the agent edit an isolated copy. Only enter a command you trust. You approve applying the changes.</p>
                  </details>
                )}
              </div>
            ))}
          </div>
          <button type="button" data-loop-add className={`${BUTTON} mt-1`} disabled={tasks.length >= 16} onClick={() => update({ tasks: [...tasks, step()] })}>
            <Plus size={14} /> Add task
          </button>
          <p className={`${SUBTLE} mt-1 flex items-center gap-1.5`}><ShieldCheck size={14} className="shrink-0" /> A separate reviewer checks the goal after all tasks finish.</p>
        </div>
        <div className="flex flex-wrap gap-3 border-t border-[var(--border)] pt-3">
          <label className={`${LABEL} flex-1`}>Parallel agents
            <select className={`${FIELD} mt-1.5 block h-9 w-full`} value={parallel} onChange={(e) => update({ parallel: Number(e.target.value) })}>
              {[1, 2, 3, 4].map((value) => <option key={value}>{value}</option>)}
            </select>
          </label>
          <label className={`${LABEL} flex-1`}>Launch limit
            <input type="number" min={1} max={100} required className={`${FIELD} mt-1.5 block h-9 w-full`}
              value={budget || ""} onChange={(e) => update({ budget: Number(e.target.value) })} />
          </label>
          {repeats && (
            <label className={`${LABEL} min-w-28 flex-1`}>Every (minutes)
              <input type="number" min={15} max={10080} required className={`${FIELD} mt-1.5 block h-9 w-full`}
                value={minutes > 0 ? minutes : ""} onChange={(e) => update({ interval_minutes: Number(e.target.value) || -1 })} />
            </label>
          )}
        </div>
        <p className={SUBTLE}>Reviews and retries count toward the limit. Agents use your frontier subscriptions only. Saving leaves the loop paused.</p>
        {repeats && hasCommands && <p role="alert" className="text-[var(--warning)]">Clear the check commands to run this loop read-only on a schedule.</p>}
        {budget > 0 && budget <= tasks.length && <p className="text-[var(--warning)]">A full run needs at least {tasks.length + 1} launches. You’ll need to renew this limit to finish.</p>}
        <div className="flex items-center justify-end gap-2">
          {onBack && <button type="button" className={BUTTON} onClick={onBack}><ArrowLeft size={14} /> Back</button>}
          <button type="submit" data-loop-save className={PRIMARY} disabled={busy || invalid}>
            {busy ? <Loader2 className="animate-spin" size={14} /> : <Check size={14} />} Save loop
          </button>
        </div>
      </fieldset>
    </form>
  );
}

function Status({ value }: { value: keyof typeof STATUSES }) {
  const color = value === "done" || value === "completed" ? "var(--success)"
    : value === "running" || value === "scheduled" ? "var(--accent)"
    : value === "blocked" ? "var(--danger)"
    : value === "review" || value === "approval" || value === "budget" ? "var(--warning)" : "var(--fg-subtle)";
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 text-xs font-medium" style={{ color }}>
      <span aria-hidden className="size-1.5 rounded-full bg-current" />{STATUSES[value]}
    </span>
  );
}

type Act = (action: Action | "guide", task?: number) => void;

// Keep a worker reply separate from an unsent message to the thread.
function RetryReply({ draftKey, title, busy, onCancel, onSend }: {
  draftKey: string; title: string; busy: boolean; onCancel: () => void; onSend: (text: string) => void;
}) {
  const [text, setText] = useState(() => loadDraft(draftKey).text);
  return (
    <form className="nb-composer-shell rounded-[24px] p-3" data-loop-reply
      onSubmit={event => { event.preventDefault(); if (!busy && text.trim()) onSend(text.trim()); }}>
      <div className="mb-2 flex items-center gap-2 text-xs">
        <RotateCcw size={14} className="shrink-0 text-[var(--accent)]" />
        <span className="truncate font-medium">Retry · {title}</span>
        <button type="button" className={`${BUTTON} ml-auto`} disabled={busy} onClick={onCancel}>Back to chat</button>
      </div>
      <textarea autoFocus aria-label="Retry guidance" maxLength={1200} disabled={busy}
        className="nb-composer-input min-h-14 w-full resize-none bg-transparent px-1 text-sm outline-none"
        placeholder="What should the agent check or change this time?" value={text}
        onChange={event => {
          const text = event.target.value;
          setText(text);
          saveDraft(draftKey, { ...loadDraft(draftKey), text });
        }}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel(); }
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            event.stopPropagation();
            event.currentTarget.form?.requestSubmit();
          }
        }} />
      <div className="flex items-center justify-between gap-2">
        <span className={SUBTLE}>One retry · Same permissions</span>
        <button type="submit" data-retry-guidance className={PRIMARY} disabled={busy || !text.trim()}>Send and retry</button>
      </div>
    </form>
  );
}

function TaskRow({ index, task, act, busy, stopped, inspect }: {
  inspect: (id: string) => void;
  index: number; task: Task; act: Act; busy: boolean; stopped: boolean;
}) {
  const { status, final_check: final } = task;
  const assigned = task.lane_id && ["running", "queued", "approval"].includes(status);
  const Icon = status === "done" ? CircleCheck : status === "running" ? Loader2 : final ? ShieldCheck : task.command ? GitMerge : Eye;
  return (
    <li data-loop-status={status} className={`min-w-0 py-1 ${status === "blocked" ? "rounded-xl bg-[color-mix(in_srgb,var(--warning)_7%,transparent)]" : ""}`}>
      <details className="peer group">
        <summary className="flex cursor-pointer list-none items-start gap-2.5 rounded-xl px-2 py-2.5 hover:bg-[var(--surface-hover)] [&::-webkit-details-marker]:hidden">
          <Icon aria-hidden size={16} className={`mt-0.5 shrink-0 ${status === "done" ? "text-[var(--success)]" : status === "running" ? "animate-spin text-[var(--accent)]" : "text-[var(--fg-subtle)]"}`} />
          <span className="flex min-w-0 flex-1 flex-wrap items-start gap-x-3 gap-y-1">
            <span className="min-w-[min(100%,12rem)] flex-1">
              <span className="block font-medium leading-relaxed [overflow-wrap:anywhere]">
                {!final && <span className="mr-1.5 font-mono text-[11px] text-[var(--fg-subtle)]">{index + 1}.</span>}
                {task.title}
              </span>
              <span className={`${SUBTLE} block [overflow-wrap:anywhere]`}>
                {task.repair && "Repair · "}{final ? "Final review" : task.command ? "Isolated copy" : "Read only"}
                {!!task.depends_on.length && !final && ` · After ${task.depends_on.map((i) => i + 1).join(", ")}`}
                {task.worker && ` · ${task.worker}`}
                {task.attempts > 1 && ` · Attempt ${task.attempts}`}
              </span>
            </span>
            <Status value={task.retry_at && status === "waiting" ? "queued" : status} />
          </span>
          <ChevronRight aria-hidden size={14} className="mt-0.5 shrink-0 text-[var(--fg-subtle)] transition-transform group-open:rotate-90" />
        </summary>
        <div className="mx-1 mb-2 space-y-2 rounded-xl bg-[var(--bg)] p-3 leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]">
          {task.command && <div><span className={LABEL}>Check</span><code className="block whitespace-pre-wrap">{task.command}</code></div>}
          {!!task.files.length && <div><span className={LABEL}>Changed files</span>{task.files.map((file) => <code className="block" key={file}>{file}</code>)}</div>}
          <div>
            <span className={LABEL}>Evidence</span>
            <p className="max-h-56 overflow-y-auto whitespace-pre-wrap select-text">{task.evidence || "No evidence yet."}</p>
          </div>
          {!stopped && status === "blocked" && (
            <div className="flex flex-wrap items-center gap-2">
              <button type="button" data-guide-retry className={PRIMARY} disabled={busy} onClick={() => act("guide", index)}>Retry with guidance</button>
              <button type="button" className={BUTTON} disabled={busy} onClick={() => act("retry", index)}>Retry without guidance</button>
            </div>
          )}
          {task.lane_id && <button type="button" className={BUTTON} disabled={busy} onClick={() => inspect(task.lane_id!)}>
            {status === "approval" ? "Review request" : "Open agent"} <ChevronRight size={13} />
          </button>}
          {!stopped && status === "review" && (
            <ConfirmButton key={task.lane_id} label="Apply changes" question="Apply these changes to the project?" confirm="Apply" disabled={busy}
              onConfirm={() => act("apply", index)} className={PRIMARY}><GitMerge size={14} /> Apply changes</ConfirmButton>
          )}
        </div>
      </details>
      {assigned && (
        <div className="flex items-center gap-2 pr-2 pb-1 pl-8 peer-open:hidden">
          <span className={`${SUBTLE} min-w-0 flex-1 truncate`}>{task.evidence}</span>
          <button type="button" data-open-loop-agent={task.lane_id} className={`${BUTTON} shrink-0 bg-[var(--accent-soft)]`}
            disabled={busy} onClick={() => inspect(task.lane_id!)}>
            {status === "approval" ? "Review request" : "Open agent"} <ChevronRight size={13} />
          </button>
        </div>
      )}
      {!stopped && status === "blocked" && (
        <div className="flex flex-wrap items-center gap-x-3 pl-8 pr-2 pb-1 peer-open:hidden">
          <p className={`${SUBTLE} line-clamp-2 min-w-0 flex-1 [overflow-wrap:anywhere]`}>{task.evidence}</p>
          <button type="button" className={BUTTON} disabled={busy} onClick={() => act("retry", index)}><RotateCcw size={13} /> Retry</button>
        </div>
      )}
    </li>
  );
}

type LoopTab = "tasks" | "activity";

function Board({ loop, busy, act, duplicate, inspect, tab, setTab }: {
  tab: LoopTab; setTab: (tab: LoopTab) => void;
  inspect: (id: string) => void; loop: Loop; busy: boolean; act: Act; duplicate: () => void }) {
  const { status, tasks, interval_minutes: minutes } = loop;
  const active = tasks.filter((task) => task.status === "running").length;
  const queued = tasks.filter((task) => task.status === "queued" || (task.status === "waiting" && task.retry_at)).length;
  const assigned = tasks.some((task) => ["running", "queued", "approval"].includes(task.status));
  const ended = status === "stopped" || status === "completed";
  const repaired = tasks.some(t => t.repair);
  const canRepair = !assigned && (status === "paused" || (status === "blocked" && tasks.at(-1)?.status === "blocked"
    && tasks.slice(0, -1).every(t => t.status === "done") && !repaired));
  const mode = loop.repair_mode ?? "off";
  const cadence = minutes % 1440 === 0 ? `${minutes / 1440}d` : minutes % 60 === 0 ? `${minutes / 60}h` : `${minutes} min`;
  return (
    <div className="space-y-3">
      <div className="rounded-2xl border border-[var(--border)] bg-linear-to-br from-[var(--accent-soft)] to-[var(--surface-elevated)] p-3">
        <div className="flex items-start gap-4">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-x-3">
              <span className={`${SUBTLE} inline-flex items-center gap-1`}>
                {minutes ? <><Repeat2 size={13} /> {minutes === 1440 ? "Daily" : `Every ${cadence}`} · Cycle {loop.cycle}</> : <><ListChecks size={13} /> Run once</>}
              </span>
            </div>
            <h3 className="mt-1 max-h-32 overflow-y-auto text-base font-semibold leading-snug tracking-[-0.01em] whitespace-pre-wrap select-text [overflow-wrap:anywhere]">{loop.goal}</h3>
          </div>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs tabular-nums text-[var(--fg-muted)]">
          <span>{active} of {loop.parallel} agents active</span>
          {queued > 0 && <span className="text-[var(--warning)]">{queued} waiting for provider</span>}
          <span>{loop.used} of {loop.budget} launches used</span>
          {loop.next_at && <span className="inline-flex items-center gap-1"><Clock3 size={12} /> Next {formatMoment(loop.next_at)}</span>}
        </div>
        {status === "paused" && <p className={`${SUBTLE} mt-2`}>{assigned ? "Assigned agents can finish. No new work will start." : "Frontier subscriptions only. Agents keep working when you switch threads."}</p>}
        {status === "budget" && <p className={`${SUBTLE} mt-2`}>Renew to allow another {loop.budget} launches, including retries and reviews.</p>}
        {tasks.some((task) => task.status === "review") && !ended && <p className={`${SUBTLE} mt-2`}>Expand a task marked “Ready to apply” to review the files and apply changes.</p>}
        <div className="mt-3 flex flex-wrap items-center gap-1">
          {status === "budget" && <button type="button" className={PRIMARY} disabled={busy} onClick={() => act("renew")}><RotateCcw size={13} /> Renew and resume</button>}
          {!ended && (loop.used > 0 || status !== "paused") && <ConfirmButton label="Stop loop" question="Cancel active work and stop this loop?" confirm="Stop loop" className={BUTTON}
            disabled={busy} onConfirm={() => act("stop")}><Square size={12} /> Stop</ConfirmButton>}
          <button type="button" disabled={busy} className={BUTTON} onClick={duplicate}>Copy as draft</button>
          {(ended || (status === "paused" && !assigned)) && <ConfirmButton label="Delete loop" question="Delete this loop and its history?" confirm="Delete" className={`${BUTTON} ml-auto`}
            disabled={busy} onConfirm={() => act("delete")}><Trash2 size={14} /></ConfirmButton>}
        </div>
      </div>
      {status === "scheduled" && tasks.at(-1)?.finding && (
        <p role="status" className={SUBTLE}>The review found unresolved issues. Monitoring will continue on schedule.</p>
      )}
      <Segmented label="Loop details" value={tab} onChange={setTab} options={[["tasks", "Tasks"], ["activity", "Activity"]]} />
      <ol hidden={tab !== "tasks"} className="divide-y divide-[var(--border)]">
        {tasks.map((task, i) => <TaskRow inspect={inspect} key={`${i}:${task.lane_id ?? "pending"}`} index={i} task={task} act={act} busy={busy} stopped={ended} />)}
      </ol>
      {tab === "activity" && (
        <ol className="divide-y divide-[var(--border)]">
          {!loop.events.length && <li className={SUBTLE}>No activity yet.</li>}
          {[...loop.events].reverse().map((event, i) => (
            <li key={i} className="flex flex-wrap gap-x-4 py-2.5">
              <time dateTime={event.at} className={`${SUBTLE} w-32 shrink-0 tabular-nums`}>{formatMoment(event.at)}</time>
              <span className="min-w-[min(100%,14rem)] flex-1 select-text [overflow-wrap:anywhere]">{event.message}</span>
              {event.lane_id && <button type="button" className={BUTTON} disabled={busy} onClick={() => inspect(event.lane_id!)}>Open agent</button>}
            </li>
          ))}
        </ol>
      )}
      {!ended && (canRepair || mode !== "off") && (
        <details data-loop-repairs className="group space-y-2 rounded-xl border border-[var(--border)] px-3 py-2">
          <summary className="cursor-pointer py-1 text-[var(--fg-muted)] touch:py-3">Repair settings · {mode === "copy" ? "Isolated edits" : mode === "read" ? "Read only" : "Off"}</summary>
          <div className="flex flex-wrap items-center justify-between gap-1">
            <h4 className="font-semibold">After a failed review</h4>
            {mode !== "off" && <button type="button" className={BUTTON} disabled={busy} onClick={() => act("repair_off")}>Turn off repairs</button>}
          </div>
          <p className={SUBTLE}>{repaired ? "Repair used this cycle. A second failure needs your decision." :
            mode === "copy" ? "One repair in a Git copy, then a fresh review. You decide whether to apply changes." :
            mode === "read" ? "One read-only investigation, then a fresh review." :
            "Allow one repair per cycle. A fresh review follows. Both count toward the launch limit."}</p>
          {canRepair && !repaired && (loop.budget - loop.used < 2 ?
            <p className="text-[var(--warning)]">Two launches are needed. Copy as draft to set a new limit.</p> :
            <div className="flex flex-wrap gap-1">
              <ConfirmButton disabled={busy} className={BUTTON} label="Investigate evidence" question="Allow one read-only investigation and review per cycle?" confirm="Allow investigation" onConfirm={() => act("repair_read")}>Investigate evidence</ConfirmButton>
              <ConfirmButton disabled={busy} className={BUTTON} label="Fix in a copy" question="Allow one repair per cycle in a Git copy with git diff --check? You approve applying edits." confirm="Allow repair" onConfirm={() => act("repair_copy")}>Fix in a copy</ConfirmButton>
            </div>)}
        </details>
      )}
    </div>
  );
}

export default function LoopThread({ replyHost, initiallyExpanded, initialId, projectId, projectName, onClose, onOpenLane, onSelect, onRefresh, onOpenSource }: Props) {
  const [loops, setLoops] = useState<Loop[] | null>(null);
  const scrollArea = useRef<HTMLDivElement>(null);
  const [tab, setTab] = useState<LoopTab>("tasks");
  const [expanded, setExpanded] = useState(initiallyExpanded);
  const [reply, setReply] = useState<{ index: number; lane: Task["lane_id"] } | null>(null);
  const lastUpdate = useRef<string | null>(null);
  useEffect(() => {
    const expand = () => { setExpanded(true); setTab("tasks"); scrollArea.current?.scrollTo(0, 0); };
    window.addEventListener("nb-expand-loop", expand);
    return () => window.removeEventListener("nb-expand-loop", expand);
  }, []);
  const [editor, setEditor] = useState<Draft | null>(null);
  useEffect(() => {
    if (editor) {
      scrollArea.current?.scrollTo(0, 0);
      scrollArea.current?.querySelector<HTMLTextAreaElement>("[data-loop-goal]")?.focus({ preventScroll: true });
    }
  }, [editor]);
  const [problem, setProblem] = useState("");
  const [loadError, setLoadError] = useState("");
  const [busy, setBusy] = useState(false);
  const [discard, setDiscard] = useState<"back" | "close" | null>(null);
  const edited = useRef(false);
  function leave(to: "back" | "close") {
    if (edited.current) {
      setDiscard(to);
      return;
    }
    if (to === "close") onClose();
    else {
      setEditor(null);
      setProblem("");
    }
  }
  const path = `/api/loops/${encodeURIComponent(projectId)}`;
  const loop = loops?.find((item) => item.id === initialId);
  const target = reply && loop?.tasks[reply.index];
  const draftKey = reply && loop ? `${loop.id}:retry:${reply.index}:${reply.lane ?? loop.cycle}` : "";
  const currentReply = reply && target?.status === "blocked" && target.lane_id === reply.lane && loop?.status !== "stopped";
  useEffect(() => {
    if (reply && !currentReply) setReply(null);
  }, [currentReply, reply]);
  const finished = loop?.tasks.filter(task => task.status === "done").length ?? 0;
  const update = loop?.events.at(-1)?.at;
  const attention = loop?.tasks.find(t => t.status === "approval" || t.status === "review") ??
    (loop?.status === "blocked" ? loop.tasks.find(t => t.status === "blocked") : undefined);
  const showDecision = () => {
    setTab("tasks");
    setExpanded(true);
    requestAnimationFrame(() => {
      const task = scrollArea.current?.querySelector<HTMLDetailsElement>(`[data-loop-status="${attention?.status}"] details`);
      if (task) {
        task.open = true;
        task.querySelector("summary")?.focus({ preventScroll: true });
        task.scrollIntoView({ block: "start" });
      }
    });
  };
  useEffect(() => {
    if (update && lastUpdate.current && lastUpdate.current !== update) onRefresh();
    lastUpdate.current = update ?? null;
  }, [update, onRefresh]);
  const writing = useRef(false);

  useEffect(() => {
    if (busy) return;
    const controller = new AbortController();
    let pending = false;
    async function load() {
      if (pending || writing.current) return;
      pending = true;
      try {
        const data = await jsonFetch<{ loops: Loop[] }>(path, { signal: controller.signal, cache: "no-store" });
        if (controller.signal.aborted || writing.current) return;
        setLoops(data.loops);
        // Keep the form mounted if another window saves a loop in the meantime.
        if (!initialId) setEditor((draft) => draft ?? BLANK);
        setLoadError("");
      } catch (e) {
        if (!controller.signal.aborted) setLoadError(errorText(e));
      } finally {
        pending = false;
      }
    }
    void load();
    const timer = window.setInterval(load, 3500);
    return () => { controller.abort(); window.clearInterval(timer); };
  }, [path, busy, initialId]);

  async function write(id: string, body: Draft | { action: Action; task?: number; guidance?: string; lane_id?: string | null }) {
    if (writing.current) return;
    writing.current = true;
    setBusy(true);
    setProblem("");
    try {
      const reply = await jsonFetch<{ loop: Loop } | { ok: true }>(id ? `${path}/${encodeURIComponent(id)}` : path, {
        method: "POST", body: JSON.stringify(body),
      });
      if ("guidance" in body && body.guidance && draftKey) {
        saveDraft(draftKey, { ...loadDraft(draftKey), text: "" });
        setReply(null);
        setExpanded(false);
      }
      refreshLoops();
      if ("loop" in reply) {
        setLoops((before) => [reply.loop, ...(before ?? []).filter((item) => item.id !== reply.loop.id)]);
        if (reply.loop.id !== initialId) onSelect(reply.loop.id);
        else onRefresh();
      } else {
        setLoops((before) => before?.filter((item) => item.id !== id) ?? []);
        onRefresh();
        onClose();
      }
      edited.current = false;
      setDiscard(null);
      setEditor(null);
    } catch (e) {
      setProblem(errorText(e));
    } finally {
      writing.current = false;
      setBusy(false);
    }
  }

  async function inspect(id: string) {
    setBusy(true);
    try {
      const { lane } = await api.laneTimeline(projectId, id);
      if (!lane) throw new Error("The worker is starting. Try again in a moment.");
      setExpanded(false);
      onOpenLane(lane);
    } catch (e) {
      setProblem(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  function draft(from?: Loop) {
    setProblem("");
    setEditor(from ? {
      goal: from.goal, budget: from.budget, parallel: from.parallel, interval_minutes: from.interval_minutes,
      tasks: from.tasks.filter((task) => !task.final_check && !task.repair).map(({ title, command, depends_on }) => ({ title, command, depends_on })),
    } : BLANK);
  }

  return (
    <section data-loops-panel data-editing={editor ? "" : undefined} data-loop-thread={initialId ?? "new"} aria-label="Project loop"
      className={`flex min-h-0 flex-col border-b border-[var(--border)] ${!initialId || editor ? "flex-1" : "max-h-[52%] shrink-0"}`}>
      {currentReply && replyHost && !editor && loop && createPortal(
        <RetryReply key={draftKey} draftKey={draftKey} title={target.title} busy={busy}
          onCancel={() => setReply(null)}
          onSend={guidance => void write(loop.id, { action: "retry", task: reply.index, lane_id: reply.lane, guidance })} />,
        replyHost)}
      <div className="@container mx-auto flex w-full max-w-4xl shrink-0 flex-wrap items-center gap-2 px-3 py-1.5 text-xs">
        <Repeat2 size={16} className="hidden shrink-0 text-[var(--accent)] @md:block" />
        {loop && !editor ? (
          <>
            <span role="status"><Status value={loop.status} /></span>
            <div role="progressbar" aria-label="Tasks complete" aria-valuemin={0} aria-valuemax={loop.tasks.length} aria-valuenow={finished}
              className="flex min-w-0 items-center gap-2 text-[var(--fg-muted)]">
              <span className="hidden w-24 min-w-0 gap-0.5 @md:flex overflow-hidden rounded-full">
                {loop.tasks.map((task, i) => (
                  <span key={i} className={`h-1.5 flex-1 rounded-sm ${task.status === "done" ? "bg-[var(--success)]" :
                    task.status === "running" ? "bg-[var(--accent)]" :
                    ["approval", "review", "blocked"].includes(task.status) ? "bg-[var(--warning)]" : "bg-[var(--border-strong)]"}`} />
                ))}
              </span>
              <span className="shrink-0 font-medium tabular-nums">{finished}/{loop.tasks.length}</span>
            </div>
          </>
        ) : <span className="truncate font-semibold">{editor || !initialId ? `New loop · ${projectName}` : "Loop"}</span>}
        {loop && !editor && (
          <>
            <button type="button" onClick={() => setExpanded(v => !v)} title={loop.goal}
              aria-expanded={expanded}
              className={`min-w-0 truncate rounded-md py-1 text-left font-medium hover:text-[var(--accent)] @md:order-none @md:block @md:flex-1 ${expanded ? "hidden" : "order-last basis-full"}`}>
              {loop.goal}
            </button>
            {loop.status === "paused" && <button type="button" className={PRIMARY} data-loop-start disabled={busy} onClick={() => void write(loop.id, { action: "start" })}><Play size={13} /> {loop.used ? "Resume" : "Start loop"}</button>}
            {(loop.status === "running" || loop.status === "scheduled") && <button type="button" className={BUTTON} data-loop-pause disabled={busy} onClick={() => void write(loop.id, { action: "pause" })}><Pause size={13} /> Pause</button>}
          </>
        )}
        {attention && !editor && <button type="button" data-loop-decision onClick={showDecision} className="min-h-8 rounded-lg bg-[color-mix(in_srgb,var(--warning)_10%,transparent)] px-2 font-semibold text-[var(--warning)] touch:min-h-11 hover:bg-[var(--surface-hover)]">
          {attention.status === "review" ? "Review changes" : attention.status === "approval" ? "Review request" : "See blocker"}
        </button>}
        {loop && !editor ? <button type="button" data-toggle-loop className={`${BUTTON} ml-auto`} aria-expanded={expanded}
          onClick={() => setExpanded(v => !v)}>{expanded ? "Hide tasks" : "Tasks"}<ChevronRight size={14} className={expanded ? "rotate-90" : ""} /></button> :
          <button type="button" className={`${BUTTON} ml-auto`} onClick={() => leave(initialId ? "back" : "close")}>Cancel</button>}
      </div>
      {loop && !editor && !expanded && (
        <div className="mx-auto flex w-full max-w-4xl items-center gap-2 overflow-x-auto px-3 pb-1.5 text-xs empty:hidden">
          {attention && <span className="min-w-0 flex-1 truncate text-[var(--fg-muted)]">
            {STATUSES[attention.status]} · {attention.title}{attention.evidence && ` · ${attention.evidence}`}
          </span>}
          {attention?.status === "blocked" && !reply && (
            <button type="button" disabled={busy} data-quick-guide className={`${BUTTON} shrink-0 bg-[var(--accent-soft)]`}
              onClick={() => setReply({ index: loop.tasks.indexOf(attention), lane: attention.lane_id })}>
              <RotateCcw size={13} /> Retry with guidance
            </button>
          )}
          {loop.tasks.map((task, i) => task.lane_id && ["queued", "running", "approval"].includes(task.status) && (
            <button type="button" key={task.lane_id} data-agent-shortcut title={[task.title, task.worker].filter(Boolean).join(" · ")}
              className={`${BUTTON} min-w-24 max-w-56 bg-[var(--accent-soft)]`} disabled={busy}
              onClick={() => inspect(task.lane_id!)}>
              <span className="min-w-0 text-left">
                <span className="block truncate">{i + 1}. {task.title}</span>
                {task.worker && <span className="block truncate text-[11px] text-[var(--fg-muted)]">{task.worker}</span>}
              </span><ChevronRight className="shrink-0" size={12} />
            </button>
          ))}
          {loop.status === "running" && loop.tasks.some(t => t.status === "waiting" && t.retry_at) &&
            <span className="text-[var(--fg-muted)]">Waiting for a frontier subscription · Retrying automatically</span>}
          {loop.next_at && <span className="text-[var(--fg-muted)]">Next check {formatMoment(loop.next_at)}</span>}
        </div>
      )}
      {loop && !expanded && !editor && (loadError || problem) && (
        <p role="alert" className="mx-auto w-full max-w-4xl px-3 pb-2 text-xs text-[var(--danger)]">{problem || loadError}</p>
      )}
      <div ref={scrollArea} hidden={!expanded && !editor && !!loop} className="min-h-0 overflow-y-auto overscroll-contain">
      <div className="mx-auto max-w-4xl space-y-2 px-3 pb-4 text-[13px] text-[var(--fg)]">
        {loadError && <p role="alert" className="text-[var(--danger)]">Couldn’t refresh loops. {loadError}</p>}
        {!loops && !loadError && <p role="status" className={SUBTLE}>Loading loops…</p>}
        {loops && initialId && !loop && <p role="status">This loop is no longer available. Its conversation is preserved.</p>}
        {loops && (!initialId || loop) && (editor || !loop ? (
          <Editor initial={editor ?? BLANK} busy={busy} onSave={(value) => void write("", value)}
            onEdit={() => { edited.current = true; setDiscard(null); }} onBack={loop ? () => leave("back") : undefined} />
        ) : (
          <Board tab={tab} setTab={setTab} inspect={inspect} key={loop.id} loop={loop} busy={busy} duplicate={() => draft(loop)} act={(action, task) => {
            if (action === "guide") {
              if (task !== undefined) setReply({ index: task, lane: loop.tasks[task].lane_id });
              return;
            }
            void write(loop.id, { action, task, lane_id: task === undefined ? undefined : loop.tasks[task]?.lane_id });
          }} />
        ))}
        {!editor && <div className="flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-2">
          <span className="min-w-0 flex-1 truncate font-medium text-[var(--fg-muted)]" title={projectName}>{projectName}</span>
          {loop && !editor && (
            <>
              {loops && loops.length > 1 && <select className={`${FIELD} h-8 max-w-[48%]`} aria-label="Select loop" value={loop.id} disabled={busy}
                onChange={(e) => { setProblem(""); onSelect(e.target.value); }}>
                {loops.map((item) => <option key={item.id} value={item.id}>{STATUSES[item.status]} · {item.goal.slice(0, 80)}</option>)}
              </select>}
              <button type="button" className={BUTTON} data-loop-new onClick={() => draft()} disabled={busy}><Plus size={14} /> New loop</button>
            </>
          )}
        </div>}
        {!editor && !!loop?.sources?.length && (
          <div className="flex flex-wrap items-center gap-1">
            <span className={SUBTLE}>Source chats</span>
            {loop.sources.map((source) => (
              <button type="button" key={source.id} data-loop-source={source.id} className={`${BUTTON} max-w-full`}
                onClick={() => onOpenSource(source.id)}><span className="truncate">{source.title}</span><ChevronRight size={13} /></button>
            ))}
          </div>
        )}
        {discard && (
          <div role="group" aria-label="Discard draft?" className="sticky bottom-0 flex flex-wrap items-center justify-end gap-2 rounded-xl border border-[var(--border-strong)] bg-[var(--surface-modal)] p-2">
            <span className="mr-auto pl-1 font-medium">Discard this draft?</span>
            <button type="button" className={BUTTON} onClick={() => { edited.current = false; setDiscard(null); leave(discard); }}>Discard</button>
            <button type="button" className={PRIMARY} data-escape autoFocus onClick={() => setDiscard(null)}>Keep editing</button>
          </div>
        )}
        {problem && !discard && <p role="alert" className="sticky bottom-0 rounded-lg border border-[var(--border-strong)] bg-[var(--surface-modal)] p-3 text-[var(--danger)] [overflow-wrap:anywhere]">{problem}</p>}
      </div>
      </div>
    </section>
  );
}
