import { ArrowUpRight, ChevronDown, ChevronLeft, ChevronRight, FlaskConical, Loader2, Pencil, Play, Plus, RotateCcw, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import { clockNote, describeSchedule, formatMoment } from "../automationSchedule";
import { type AutomationExample, scheduleOf, startsOf } from "../automations/automations";
import { AutomationIdeas } from "../automations/AutomationIdeas";
import { StartFields } from "../automations/StartFields";
import { StepFields } from "../automations/StepFields";
import { TryAutomation } from "../automations/TryAutomation";
import { WebhookAddress } from "../automations/WebhookAddress";
import type { Automation, AutomationDraft, AutomationRun } from "../types";
import { formatModelLabel } from "../modelLabels";
import { chip, FIELD, LABEL } from "./formStyles";
import { Modal } from "./Modal";
import { ModelRouteSelect, type ModelCatalog } from "./ModelRouteSelect";
import { ConfirmButton } from "./SettingsRows";
import { Switch } from "./Switch";

const ICON_BUTTON =
  "inline-flex h-7 w-7 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40";
const LINK = "inline-flex items-center gap-0.5 font-medium text-[var(--accent)] hover:underline";

const STATUS: Record<AutomationRun["status"], { label: string; color: string }> = {
  running: { label: "Running now", color: "var(--accent)" },
  waiting: { label: "Needs your input", color: "var(--status-input)" },
  ok: { label: "Finished", color: "var(--success)" },
  failed: { label: "Failed", color: "var(--danger)" },
  stopped: { label: "Stopped", color: "var(--fg-subtle)" },
  skipped: { label: "Skipped", color: "var(--warning)" },
};

/** The runs of an automation, newest first. One from before runs were kept knows only its last. */
function runsOf(a: Automation): AutomationRun[] {
  if (a.runs.length || !a.last_run_at || !a.last_status) return a.runs;
  return [{ at: a.last_run_at, status: a.last_status, error: a.last_error, thread_id: a.last_thread_id, why: null, step: 0 }];
}

/** How one run went, when, why it started, and a way to its thread. */
function RunLine({
  run,
  steps,
  onOpenThread,
  onAgain,
}: {
  run: AutomationRun;
  steps: number;
  onOpenThread: (threadId: string) => void;
  /** Missing while another run goes on. */
  onAgain?: () => void;
}) {
  const { label, color } = STATUS[run.status];
  const threadId = run.thread_id;
  const partly = steps > 1 && run.status !== "ok" && run.status !== "skipped";
  return (
    <div>
      <div className="flex flex-wrap items-center gap-x-3">
        <span className="inline-flex items-center gap-1.5 tabular-nums">
          <span aria-hidden className="h-1.5 w-1.5 rounded-full" style={{ background: color }} />
          {label}
          {partly && ` at step ${run.step + 1} of ${steps}`} · {formatMoment(run.at)}
        </span>
        {threadId && (
          <button type="button" onClick={() => onOpenThread(threadId)} className={LINK}>
            {run.status === "waiting" ? "Answer" : "Open thread"} <ArrowUpRight aria-hidden className="h-3 w-3" />
          </button>
        )}
        {onAgain && run.status === "failed" && (
          <button type="button" onClick={onAgain} className={LINK}>
            Run again <RotateCcw aria-hidden className="h-3 w-3" />
          </button>
        )}
      </div>
      {run.why && <p className="mt-0.5 [overflow-wrap:anywhere]">{run.why}</p>}
      {run.error && <p className="mt-0.5 break-words text-[var(--danger)]">{run.error}</p>}
    </div>
  );
}

/** Prompts that NB Code sends by itself: list, create, edit, turn on and off, run now, delete. */
export function AutomationsPanel({
  projects,
  projectId,
  catalog,
  onOpenThread,
  onNotify,
  onClose,
}: {
  projects: Array<{ id: string; title: string }>;
  projectId: string | null;
  catalog: ModelCatalog;
  onOpenThread: (threadId: string) => void;
  onNotify: (message: string) => void;
  onClose: () => void;
}) {
  const [automations, setAutomations] = useState<Automation[] | null>(null);
  const [clock, setClock] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ id: string | null; draft: AutomationDraft } | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [openHistory, setOpenHistory] = useState<string | null>(null);
  const [openAddress, setOpenAddress] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<Record<string, number>>({});
  const leaveForm = useRef(() => {});
  const newButton = useRef<HTMLButtonElement>(null);
  const closeForm = () => {
    setEditing(null);
    requestAnimationFrame(() => newButton.current?.focus());
  };

  // The newest comes first, as in the list from the daemon.
  const put = (automation: Automation) =>
    setAutomations((prev) => {
      const list = prev ?? [];
      return list.some((a) => a.id === automation.id)
        ? list.map((a) => (a.id === automation.id ? automation : a))
        : [automation, ...list];
    });

  useEffect(() => {
    const load = () =>
      api
        .automations()
        .then((res) => {
          setAutomations(res.automations);
          setWaiting(res.waiting);
          setClock(clockNote(res.utc_offset_minutes));
          setError(null);
        })
        .catch((e) => setError(errorText(e)));
    void load();
    const onUpdated = (e: Event) => {
      put((e as CustomEvent<Automation>).detail);
      void load(); // How many events wait isn't part of it.
    };
    window.addEventListener("nb-automation-updated", onUpdated);
    window.addEventListener("nb-daemon-reconnected", load);
    return () => {
      window.removeEventListener("nb-automation-updated", onUpdated);
      window.removeEventListener("nb-daemon-reconnected", load);
    };
  }, []);

  const act = async (id: string, run: () => Promise<void>) => {
    setBusyId(id);
    try {
      await run();
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusyId(null);
    }
  };

  const edit = (a: Automation) => {
    const { project_id, title, prompt, steps, schedule, thread_mode, provider_id, model, effort, enabled } = a;
    setError(null);
    setEditing({
      id: a.id,
      draft: { project_id, title, prompt, steps, schedule, thread_mode, provider_id, model, effort, enabled },
    });
  };

  const create = (idea: Partial<AutomationDraft> = {}) => {
    setError(null);
    setEditing({
      id: null,
      draft: {
        project_id: projectId ?? projects[0]?.id ?? "",
        title: "",
        prompt: "",
        steps: [],
        schedule: { kind: "daily", time: "09:00", days: [] },
        thread_mode: "new",
        provider_id: null,
        model: null,
        effort: null,
        enabled: true,
        ...idea,
      },
    });
  };

  const run = (a: Automation, as?: { again?: string; example?: AutomationExample }) =>
    api.runAutomation(a.id, as).then(() => onNotify(`Started: ${a.title}`));
  const titleOf = (id: string) => automations?.find((a) => a.id === id)?.title;

  // The list and the form share one dialog, so closing it returns the focus to where it was opened.
  if (editing) {
    return (
      <Modal title={editing.id ? "Edit automation" : "New automation"} onClose={() => leaveForm.current()} wide>
        <AutomationForm
          initial={editing.draft}
          isNew={!editing.id}
          projects={projects}
          catalog={catalog}
          clock={clock}
          others={(automations ?? []).filter((a) => a.id !== editing.id)}
          leaveRef={leaveForm}
          onCancel={closeForm}
          onRun={async (example) => {
            const automation = automations?.find((a) => a.id === editing.id);
            if (!automation) return;
            await run(automation, { example });
            closeForm();
          }}
          onSave={async (draft) => {
            const { automation } = editing.id
              ? await api.updateAutomation(editing.id, draft)
              : await api.createAutomation(draft);
            put(automation);
            closeForm();
            // The service it waits for needs its address next.
            if (automation.schedule.kind === "webhook" && editing.draft.schedule.kind !== "webhook") setOpenAddress(automation.id);
          }}
        />
      </Modal>
    );
  }

  return (
    <Modal title="Automations" onClose={onClose} wide>
      <div data-automations="true" className="space-y-3 text-xs">
        <div className="flex items-center justify-between gap-3">
          <p className="text-[var(--fg-muted)]">
            Prompts that NB Code sends by itself while it runs: at set times, or when something happens. {clock}
          </p>
          <button
            ref={newButton}
            type="button"
            data-new-automation="true"
            onClick={() => create()}
            disabled={!projects.length || !automations}
            className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent)] px-3 py-1.5 font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-40"
          >
            <Plus aria-hidden className="h-3.5 w-3.5" /> New
          </button>
        </div>
        {error && <p role="alert" className="text-[var(--danger)]">{error}</p>}
        {!automations && !error && <p role="status" className="py-6 text-center text-[var(--fg-subtle)]">Loading…</p>}
        {automations?.length === 0 && (projects.length
          ? <AutomationIdeas onPick={create} />
          : <p className="py-6 text-center text-[var(--fg-subtle)]">Add a project first. An automation runs in one.</p>)}
        <ul className="space-y-2">
          {automations?.map((a) => {
            const project = projects.find((p) => p.id === a.project_id)?.title ?? "Unknown project";
            const [latest, ...older] = runsOf(a);
            const historyOpen = openHistory === a.id;
            const addressOpen = openAddress === a.id;
            const going = a.last_status === "running" || a.last_status === "waiting";
            const again = (at: string) => (going || busyId === a.id ? undefined : () => void act(a.id, () => run(a, { again: at })));
            const steps = a.steps.length + 1;
            return (
              <li
                key={a.id}
                data-automation={a.id}
                className="rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/60 px-3.5 py-3"
              >
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
                  <div className="min-w-0 flex-1 basis-48">
                    <div className="truncate text-[13px] font-medium text-[var(--fg)]">{a.title}</div>
                    <div className="mt-0.5 text-[11px] text-[var(--fg-muted)]">
                      {describeSchedule(a.schedule, titleOf)} · {project}
                      {steps > 1 && ` · ${steps} steps`}
                      {a.model && ` · ${formatModelLabel(a.model)}`}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-0.5">
                    <button
                      type="button"
                      aria-label={`Run ${a.title} now`}
                      title="Run now"
                      disabled={busyId === a.id || going}
                      onClick={() => void act(a.id, () => run(a))}
                      className={ICON_BUTTON}
                    >
                      {busyId === a.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                    </button>
                    <button
                      type="button"
                      aria-label={`Edit ${a.title}`}
                      title="Edit"
                      onClick={() => edit(a)}
                      className={ICON_BUTTON}
                    >
                      <Pencil className="h-3.5 w-3.5" />
                    </button>
                    <ConfirmButton
                      label={`Delete ${a.title}`}
                      question="Delete it? Its threads stay."
                      confirm="Delete"
                      disabled={busyId === a.id}
                      onConfirm={() =>
                        void act(a.id, async () => {
                          await api.deleteAutomation(a.id);
                          setAutomations((prev) => prev?.filter((x) => x.id !== a.id) ?? null);
                        })
                      }
                      className={ICON_BUTTON}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </ConfirmButton>
                    <span className="ml-1.5 inline-flex">
                      <Switch
                        label={a.title}
                        value={a.enabled}
                        disabled={busyId === a.id}
                        onChange={(enabled) =>
                          void act(a.id, async () => put((await api.updateAutomation(a.id, { enabled })).automation))
                        }
                      />
                    </span>
                  </div>
                </div>
                <div className="mt-1.5 space-y-1 text-[11px] text-[var(--fg-subtle)]">
                  {(!a.enabled || a.next_run_at || waiting[a.id]) && (
                    <div className="tabular-nums">
                      {!a.enabled ? "Off" : a.next_run_at ? `Next run · ${formatMoment(a.next_run_at)}` : `${waiting[a.id]} more waiting for their turn`}
                    </div>
                  )}
                  {a.problem && a.enabled && <p className="text-[var(--warning)] [overflow-wrap:anywhere]">{a.problem}</p>}
                  {latest && <RunLine run={latest} steps={steps} onOpenThread={onOpenThread} onAgain={again(latest.at)} />}
                  {a.last_error && a.last_error !== latest?.error && <p className="text-[var(--warning)]">{a.last_error}</p>}
                  {a.schedule.kind === "webhook" && (
                    <button
                      type="button"
                      aria-expanded={addressOpen}
                      onClick={() => setOpenAddress(addressOpen ? null : a.id)}
                      className="mr-3 inline-flex items-center gap-1 font-medium text-[var(--fg-muted)] hover:text-[var(--fg)]"
                    >
                      {addressOpen ? <ChevronDown aria-hidden className="h-3 w-3" /> : <ChevronRight aria-hidden className="h-3 w-3" />}
                      Address and secret
                    </button>
                  )}
                  {addressOpen && a.schedule.kind === "webhook" && <WebhookAddress automationId={a.id} signed={a.schedule.signed} />}
                  {older.length > 0 && (
                    <button
                      type="button"
                      aria-expanded={historyOpen}
                      onClick={() => setOpenHistory(historyOpen ? null : a.id)}
                      className="inline-flex items-center gap-1 font-medium text-[var(--fg-muted)] hover:text-[var(--fg)]"
                    >
                      {historyOpen ? <ChevronDown aria-hidden className="h-3 w-3" /> : <ChevronRight aria-hidden className="h-3 w-3" />}
                      Earlier runs ({older.length})
                    </button>
                  )}
                  {historyOpen && (
                    <ul className="space-y-1 border-l border-[var(--border)] pl-3">
                      {older.map((run) => (
                        <li key={run.at}>
                          <RunLine run={run} steps={steps} onOpenThread={onOpenThread} onAgain={again(run.at)} />
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
    </Modal>
  );
}

function AutomationForm({
  initial,
  isNew,
  projects,
  catalog,
  clock,
  others,
  leaveRef,
  onSave,
  onRun,
  onCancel,
}: {
  initial: AutomationDraft;
  isNew: boolean;
  projects: Array<{ id: string; title: string }>;
  catalog: ModelCatalog;
  clock: string;
  others: Automation[];
  /** Set to what closing the dialog should do: ask first when something was changed. */
  leaveRef: { current: () => void };
  onSave: (draft: AutomationDraft) => Promise<void>;
  onRun: (example: AutomationExample) => Promise<void>;
  onCancel: () => void;
}) {
  const [draft, setDraft] = useState(initial);
  const [starts, setStarts] = useState(() => startsOf(initial.schedule));
  const [trying, setTrying] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [leaving, setLeaving] = useState(false);
  const values = JSON.stringify([draft, starts]);
  const unchanged = useRef(values);
  const leave = () => (values === unchanged.current ? onCancel() : setLeaving(true));
  leaveRef.current = leave;
  const patch = (next: Partial<AutomationDraft>) => setDraft((prev) => ({ ...prev, ...next }));

  /** What would be saved, or what is still missing. */
  const complete = (): AutomationDraft | string => {
    const steps = draft.steps.map((step) => ({ ...step, prompt: step.prompt.trim() }));
    if (!draft.title.trim() || !draft.prompt.trim()) return "Add a title and a prompt.";
    if (steps.some((step) => !step.prompt)) return "Say what each step does, or remove it.";
    const schedule = scheduleOf(starts);
    return typeof schedule === "string" ? schedule : { ...draft, title: draft.title.trim(), prompt: draft.prompt.trim(), steps, schedule };
  };
  const ready = complete();

  const save = async () => {
    if (typeof ready === "string") {
      setError(ready);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onSave(ready);
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  return (
    <form
      data-automation-form="true"
      // The buttons at the end stay in view, and must not cover a field that gets the focus.
      className="space-y-3.5 text-xs [&_:is(button,input,select,textarea)]:scroll-mb-20"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="grid gap-1">
          <span className={LABEL}>Title</span>
          <input
            autoFocus
            value={draft.title}
            onChange={(e) => patch({ title: e.target.value })}
            placeholder="Morning issue triage"
            className={`${FIELD} h-8`}
          />
        </label>
        <label className="grid gap-1">
          <span className={LABEL}>Project</span>
          <select
            value={draft.project_id}
            onChange={(e) => patch({ project_id: e.target.value })}
            className={`${FIELD} h-8`}
          >
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.title}
              </option>
            ))}
          </select>
        </label>
      </div>
      <label className="grid gap-1">
        <span className={LABEL}>Prompt</span>
        <textarea
          rows={5}
          value={draft.prompt}
          onChange={(e) => patch({ prompt: e.target.value })}
          placeholder="What the agent should do each time"
          className={`${FIELD} resize-y py-2 leading-relaxed`}
        />
      </label>
      <StepFields steps={draft.steps} onChange={(steps) => patch({ steps })} />
      <StartFields starts={starts} onChange={setStarts} clock={clock} others={others} isNew={isNew} />
      <fieldset>
        <legend className={`${LABEL} mb-1`}>Thread</legend>
        <div className="flex flex-wrap gap-1.5">
          <button
            type="button"
            aria-pressed={draft.thread_mode === "new"}
            onClick={() => patch({ thread_mode: "new" })}
            className={chip(draft.thread_mode === "new")}
          >
            New thread each time
          </button>
          <button
            type="button"
            aria-pressed={draft.thread_mode === "continue"}
            onClick={() => patch({ thread_mode: "continue" })}
            className={chip(draft.thread_mode === "continue")}
          >
            Continue the same thread
          </button>
          <button
            type="button"
            aria-pressed={draft.thread_mode === "copy"}
            onClick={() => patch({ thread_mode: "copy" })}
            className={chip(draft.thread_mode === "copy")}
          >
            New separate copy each time
          </button>
        </div>
        {draft.thread_mode === "copy" && (
          <p className="mt-1.5 text-[11px] leading-relaxed text-[var(--fg-subtle)]">
            {starts.kind === "pull_request" || starts.kind === "check_failed"
              ? "The agent works on the pull request's branch, away from your own files."
              : "The agent works on a branch of its own, away from your own files."}
          </p>
        )}
      </fieldset>
      <div className="grid gap-1">
        <span className={LABEL}>Model</span>
        <ModelRouteSelect
          catalog={catalog}
          emptyLabel="Project default"
          value={
            draft.provider_id
              ? { provider_id: draft.provider_id, model: draft.model ?? "", effort: draft.effort ?? "" }
              : null
          }
          onChange={(route) =>
            patch({
              provider_id: route?.provider_id ?? null,
              model: route?.model ?? null,
              effort: route?.effort || null,
            })
          }
        />
      </div>
      {trying && typeof ready !== "string" && (
        <TryAutomation key={ready.schedule.kind} draft={ready} onRun={!isNew && values === unchanged.current ? onRun : undefined} />
      )}
      {leaving ? (
        <div role="group" aria-label="Discard your changes?" className="flex flex-wrap items-center justify-end gap-2 pt-1">
          <span className="flex-1 text-[var(--fg-muted)]">Discard your changes?</span>
          <button type="button" onClick={onCancel} className="h-8 rounded-lg bg-[var(--danger)] px-3 font-semibold text-[var(--danger-fg)] hover:brightness-110">
            Discard
          </button>
          <button type="button" data-escape autoFocus onClick={() => setLeaving(false)} className={chip(false)}>
            Keep editing
          </button>
        </div>
      ) : (
        <div className="sticky -bottom-5 -mx-5 -mb-5 flex flex-wrap items-center justify-between gap-2 rounded-b-[22px] bg-[var(--surface-modal,var(--surface))] px-5 pb-5 pt-3">
          {/* Next to the buttons, which stay in view. The end of a long form doesn't. */}
          {error ? <p role="alert" className="basis-full text-[var(--danger)]">{error}</p>
            : trying && typeof ready === "string" && <p role="status" className="basis-full text-[var(--fg-muted)]">To test it: {ready}</p>}
          <button type="button" onClick={leave} className={`${chip(false)} inline-flex items-center gap-1`}>
            <ChevronLeft aria-hidden className="h-3.5 w-3.5" /> Back
          </button>
          <button type="button" aria-label="Test with an example" aria-expanded={trying} onClick={() => setTrying(!trying)} className={`${chip(trying)} ml-auto inline-flex items-center gap-1.5`}>
            <FlaskConical aria-hidden className="h-3.5 w-3.5" /> <span>Test<span className="max-sm:hidden"> with an example</span></span>
          </button>
          <button
            type="submit"
            disabled={busy}
            className="h-8 rounded-lg bg-[var(--accent)] px-4 font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-60"
          >
            {busy ? "Saving…" : isNew ? "Create" : "Save"}
          </button>
        </div>
      )}
    </form>
  );
}
