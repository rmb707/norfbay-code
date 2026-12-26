import {
  ArrowDown,
  ArrowUp,
  Check,
  CheckCircle2,
  Circle,
  HelpCircle,
  ListChecks,
  Loader2,
  MessageSquare,
  MinusCircle,
  Plus,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { errorText } from "../api";
import { bareCommand, CodeText, PlanField } from "./PlanText";

export type PlanState = "draft" | "approved" | "executing" | "completed";
export type PlanStepStatus = "pending" | "in_progress" | "completed" | "skipped";

export interface PlanStep {
  id: string;
  text: string;
  files: string[];
  status: PlanStepStatus;
  checked: boolean;
}

export interface ThreadPlan {
  id: string;
  thread_id: string;
  project_id: string;
  timeline_item_id?: string | null;
  title: string;
  summary: string;
  steps: PlanStep[];
  checks: string[];
  open_questions: string[];
  state: PlanState;
  revision_feedback?: string | null;
  created_at: string;
  updated_at: string;
}

export interface PlanCardProps {
  plan: ThreadPlan;
  busy?: boolean;
  onUpdate: (
    planId: string,
    patch: { title?: string; steps?: PlanStep[]; checks?: string[] },
  ) => Promise<void>;
  onApprove: (
    planId: string,
    payload: { steps: PlanStep[]; checks: string[]; note?: string },
  ) => Promise<void>;
  onRevise: (planId: string, feedback: string) => Promise<void>;
  onStepStatusChange?: (planId: string, stepId: string, status: PlanStepStatus) => Promise<void>;
}

const STATE_META: Record<PlanState, { label: string; className: string }> = {
  draft: {
    label: "Draft",
    className: "border-[var(--border-strong)] bg-[var(--bg)] text-[var(--fg-muted)]",
  },
  approved: {
    label: "Approved",
    className: "border-[var(--accent)]/30 bg-[var(--accent-soft)] text-[var(--accent)]",
  },
  executing: {
    label: "Building",
    className: "border-[var(--warning)]/35 bg-[var(--warning)]/12 text-[var(--warning)]",
  },
  completed: {
    label: "Completed",
    className: "border-[var(--success)]/35 bg-[var(--success)]/12 text-[var(--success)]",
  },
};

const NEXT_STEP_STATUS: Record<PlanStepStatus, PlanStepStatus> = {
  pending: "in_progress",
  in_progress: "completed",
  completed: "skipped",
  skipped: "pending",
};

/** Returns a new array with the step at `index` moved one slot up (-1) or down (+1). */
export function reorderPlanSteps(steps: PlanStep[], index: number, direction: -1 | 1): PlanStep[] {
  const target = index + direction;
  if (index < 0 || index >= steps.length || target < 0 || target >= steps.length) {
    return steps.slice();
  }
  const next = steps.slice();
  const current = next[index];
  next[index] = next[target];
  next[target] = current;
  return next;
}

/** Counts completion across checked, non-skipped steps. */
export function planProgress(steps: PlanStep[]): { completed: number; total: number; percent: number } {
  const active = steps.filter((step) => step.checked && step.status !== "skipped");
  const total = active.length;
  if (total === 0) return { completed: 0, total: 0, percent: 0 };
  const completed = active.filter((step) => step.status === "completed").length;
  return { completed, total, percent: Math.round((completed / total) * 100) };
}

function StepStatusIcon({ status, atWork }: { status: PlanStepStatus; atWork: boolean }) {
  switch (status) {
    case "in_progress":
      return <Loader2 className={`h-4 w-4 shrink-0 ${atWork ? "animate-spin" : ""} text-[var(--warning)]`} aria-hidden="true" />;
    case "completed":
      return <CheckCircle2 className="h-4 w-4 shrink-0 text-[var(--success)]" aria-hidden="true" />;
    case "skipped":
      return <MinusCircle className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" aria-hidden="true" />;
    default:
      return <Circle className="h-4 w-4 shrink-0 text-[var(--fg-subtle)]" aria-hidden="true" />;
  }
}

export function PlanCard({
  plan,
  busy = false,
  onUpdate,
  onApprove,
  onRevise,
  onStepStatusChange,
}: PlanCardProps) {
  const [title, setTitle] = useState(plan.title);
  const [steps, setSteps] = useState<PlanStep[]>(plan.steps);
  const [checks, setChecks] = useState<string[]>(plan.checks);
  const [newCheck, setNewCheck] = useState("");
  const [reviseOpen, setReviseOpen] = useState(false);
  const [reviseFeedback, setReviseFeedback] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const isDraft = plan.state === "draft";
  const card = useRef<HTMLElement>(null);
  /** How many changes are on their way to the daemon. Until all are there, what is on screen is newer. */
  const unsaved = useRef(0);

  useEffect(() => {
    if (unsaved.current) return;
    // Someone types here. What they wrote is sent when they leave the field.
    if (isDraft && document.activeElement?.matches("input[type=text], [data-plan-field]") && card.current?.contains(document.activeElement)) return;
    setTitle(plan.title);
    setSteps(plan.steps);
    setChecks(plan.checks);
    setError(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [plan.id, plan.updated_at]);

  const showFooter = plan.state === "draft" || plan.state === "approved";
  const disabled = busy || saving;
  const progress = planProgress(steps);
  const checkedCount = steps.filter((step) => step.checked).length;
  const stateMeta = plan.state === "executing" && !busy ? { ...STATE_META.executing, label: "Unfinished" } : STATE_META[plan.state];

  const runUpdate = (patch: { title?: string; steps?: PlanStep[]; checks?: string[] }) => {
    setError(null);
    unsaved.current += 1;
    onUpdate(plan.id, patch)
      .catch((e) => setError(errorText(e)))
      .finally(() => (unsaved.current -= 1));
  };

  // Going to another thread takes the field away before it is left.
  const leave = useRef(() => {});
  leave.current = () => {
    if (!isDraft) return;
    const typed = steps.filter((step) => step.text.trim() && plan.steps.some((saved) => saved.id === step.id && saved.text !== step.text.trim()));
    if (typed.length) runUpdate({ steps: steps.map((step) => (step.text.trim() ? step : (plan.steps.find((saved) => saved.id === step.id) ?? step))) });
    if (title.trim() && title.trim() !== plan.title) runUpdate({ title: title.trim() });
  };
  useEffect(() => () => leave.current(), []);

  const commitTitle = () => {
    const trimmed = title.trim();
    if (!trimmed) {
      setTitle(plan.title);
      return;
    }
    if (trimmed !== plan.title) {
      setTitle(trimmed);
      runUpdate({ title: trimmed });
    }
  };

  const commitStepText = (stepId: string) => {
    const next = steps.map((step) =>
      step.id === stepId ? { ...step, text: step.text.trim() } : step,
    );
    const prev = plan.steps.find((step) => step.id === stepId);
    const updated = next.find((step) => step.id === stepId);
    if (!updated) return;
    if (!updated.text) {
      setSteps(steps.map((step) => (step.id === stepId && prev ? prev : step)));
      return;
    }
    setSteps(next);
    if (!prev || prev.text !== updated.text) {
      runUpdate({ steps: next });
    }
  };

  const toggleStepChecked = (stepId: string) => {
    const next = steps.map((step) =>
      step.id === stepId ? { ...step, checked: !step.checked } : step,
    );
    setSteps(next);
    runUpdate({ steps: next });
  };

  const moveStep = (index: number, direction: -1 | 1) => {
    const next = reorderPlanSteps(steps, index, direction);
    setSteps(next);
    runUpdate({ steps: next });
  };

  const removeStep = (stepId: string) => {
    const next = steps.filter((step) => step.id !== stepId);
    setSteps(next);
    runUpdate({ steps: next });
  };

  const addStep = () => {
    const id = `step-${Date.now().toString(36)}-${steps.length + 1}`;
    const next: PlanStep[] = [
      ...steps,
      { id, text: "New step", files: [], status: "pending", checked: true },
    ];
    setSteps(next);
    runUpdate({ steps: next });
  };

  const addCheck = () => {
    const trimmed = newCheck.trim();
    if (!trimmed) return;
    if (checks.includes(trimmed)) {
      setNewCheck("");
      return;
    }
    const next = [...checks, trimmed];
    setChecks(next);
    setNewCheck("");
    runUpdate({ checks: next });
  };

  const removeCheck = (index: number) => {
    const next = checks.filter((_, i) => i !== index);
    setChecks(next);
    runUpdate({ checks: next });
  };

  const handleApprove = async () => {
    if (disabled || checkedCount === 0) return;
    setSaving(true);
    setError(null);
    try {
      await onApprove(plan.id, { steps, checks });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  const handleRevise = async () => {
    const feedback = reviseFeedback.trim();
    if (disabled || !feedback) return;
    setSaving(true);
    setError(null);
    try {
      await onRevise(plan.id, feedback);
      setReviseFeedback("");
      setReviseOpen(false);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  const cycleStatus = async (step: PlanStep) => {
    if (!onStepStatusChange || disabled) return;
    setSaving(true);
    setError(null);
    try {
      await onStepStatusChange(plan.id, step.id, NEXT_STEP_STATUS[step.status]);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <section
      ref={card}
      data-plan-card="true"
      data-plan-id={plan.id}
      data-plan-state={plan.state}
      className="min-w-0 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface)] text-[var(--fg)] shadow-sm"
    >
      <header className="flex flex-wrap items-center gap-2 border-b border-[var(--border)] px-3.5 py-2.5 sm:px-4">
        <ListChecks className="h-4 w-4 shrink-0 text-[var(--accent)]" aria-hidden="true" />
        <div className="min-w-0 flex-1 basis-40">
          {isDraft ? (
            <PlanField
              value={title}
              label="Plan title"
              disabled={disabled}
              onChange={setTitle}
              onLeave={commitTitle}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  // Leaving the field saves what is in it, so the old title has to be back first.
                  flushSync(() => setTitle(plan.title));
                  e.currentTarget.blur();
                }
              }}
              className="text-[14px] font-semibold leading-snug tracking-[-0.01em] text-[var(--fg)]"
            />
          ) : (
            <h3 className="text-[14px] font-semibold leading-snug tracking-[-0.01em] text-[var(--fg)] [overflow-wrap:anywhere]">
              <CodeText text={plan.title} />
            </h3>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <span
            className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] font-medium ${stateMeta.className}`}
          >
            {stateMeta.label}
          </span>
          <span className="tabular-nums text-[11px] font-medium text-[var(--fg-muted)]">
            {progress.completed} / {progress.total} steps
          </span>
        </div>
      </header>

      <div className="space-y-3.5 p-3.5 sm:p-4">
        {plan.summary.trim() && (
          <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere]"><CodeText text={plan.summary} /></p>
        )}

        {plan.revision_feedback?.trim() && (
          <div className="flex items-start gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2 text-[12px] text-[var(--fg-muted)]">
            <MessageSquare className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent)]" aria-hidden="true" />
            <div className="min-w-0 flex-1">
              <span className="font-medium text-[var(--fg)]">Last revision note: </span>
              <span>{plan.revision_feedback}</span>
            </div>
          </div>
        )}

        {plan.state !== "draft" && progress.total > 0 && (
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg)]" aria-hidden="true">
            <div
              className="h-full rounded-full transition-all duration-300"
              style={{
                width: `${progress.percent}%`,
                backgroundColor: plan.state === "completed" ? "var(--success)" : "var(--accent)",
              }}
            />
          </div>
        )}

        <div data-plan-steps="true" className="space-y-1.5">
          {steps.map((step, index) => (
            <div
              key={step.id}
              data-plan-step={step.id}
              data-plan-step-status={step.status}
              className={`rounded-xl border border-[var(--border)] bg-[var(--bg)] px-2.5 py-2 transition ${
                !step.checked && isDraft ? "opacity-60" : ""
              }`}
            >
              <div className="flex flex-wrap items-start gap-x-2 gap-y-1">
                {isDraft ? (
                  <input
                    type="checkbox"
                    data-plan-step-check={step.id}
                    checked={step.checked}
                    disabled={disabled}
                    aria-label={`Include step ${index + 1}`}
                    onChange={() => toggleStepChecked(step.id)}
                    className="mt-1 h-4 w-4 shrink-0 cursor-pointer accent-[var(--accent)]"
                  />
                ) : onStepStatusChange ? (
                  <button
                    type="button"
                    disabled={disabled}
                    onClick={() => void cycleStatus(step)}
                    title={`Status: ${step.status.replace("_", " ")}. Click to change.`}
                    aria-label={`Toggle status for step ${index + 1}`}
                    className="mt-0.5 inline-flex shrink-0 items-center justify-center rounded-md p-0.5 transition hover:bg-[var(--surface-hover)] disabled:opacity-60"
                  >
                    <StepStatusIcon status={step.status} atWork={busy} />
                  </button>
                ) : (
                  <span className="mt-0.5 inline-flex shrink-0 p-0.5">
                    <StepStatusIcon status={step.status} atWork={busy} />
                  </span>
                )}

                <div className="min-w-0 flex-1 basis-52 space-y-1.5">
                  {isDraft ? (
                    <PlanField
                      step={step.id}
                      value={step.text}
                      label={`Step ${index + 1}`}
                      disabled={disabled}
                      onChange={(text) => setSteps((prev) => prev.map((item) => (item.id === step.id ? { ...item, text } : item)))}
                      onLeave={() => commitStepText(step.id)}
                      className="text-[13px] leading-snug text-[var(--fg)]"
                    />
                  ) : (
                    <p
                      className={`text-[13px] leading-snug [overflow-wrap:anywhere] ${
                        step.status === "skipped" || !step.checked
                          ? "text-[var(--fg-subtle)] line-through"
                          : step.status === "completed"
                            ? "text-[var(--fg-muted)]"
                            : "text-[var(--fg)]"
                      }`}
                    >
                      <CodeText text={step.text} />
                    </p>
                  )}

                  {step.files.length > 0 && (
                    <div className="flex flex-wrap gap-1">
                      {step.files.map((file) => (
                        <span
                          key={file}
                          className="max-w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--fg-subtle)] [overflow-wrap:anywhere]"
                        >
                          {file}
                        </span>
                      ))}
                    </div>
                  )}
                </div>

                {isDraft && (
                  <div className="ml-auto flex shrink-0 items-center gap-0.5">
                    <button
                      type="button"
                      data-plan-step-up={step.id}
                      disabled={disabled || index === 0}
                      aria-label={`Move step ${index + 1} up`}
                      onClick={() => moveStep(index, -1)}
                      className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-35"
                    >
                      <ArrowUp className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      data-plan-step-down={step.id}
                      disabled={disabled || index === steps.length - 1}
                      aria-label={`Move step ${index + 1} down`}
                      onClick={() => moveStep(index, 1)}
                      className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-35"
                    >
                      <ArrowDown className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      disabled={disabled}
                      aria-label={`Remove step ${index + 1}`}
                      onClick={() => removeStep(step.id)}
                      className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:opacity-35"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                )}
              </div>
            </div>
          ))}

          {isDraft && (
            <button
              type="button"
              data-plan-add-step="true"
              disabled={disabled}
              onClick={addStep}
              className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-[12px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)] disabled:opacity-50"
            >
              <Plus className="h-3.5 w-3.5" /> Add step
            </button>
          )}
        </div>

        {(checks.length > 0 || isDraft) && (
          <div className="space-y-1.5">
            <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.04em] text-[var(--fg-subtle)]">
              <Terminal className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Checks</span>
            </div>
            {checks.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {checks.map((check, i) => (
                  <span
                    key={`${check}-${i}`}
                    className="inline-flex max-w-full items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-1 font-mono text-[11px] text-[var(--fg-muted)]"
                  >
                    <span className="min-w-0 [overflow-wrap:anywhere]">
                      <CodeText text={bareCommand(check)} />
                    </span>
                    {isDraft && (
                      <button
                        type="button"
                        disabled={disabled}
                        aria-label={`Remove check ${bareCommand(check)}`}
                        onClick={() => removeCheck(i)}
                        className="shrink-0 rounded p-0.5 text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:opacity-40"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    )}
                  </span>
                ))}
              </div>
            )}
            {isDraft && (
              <div className="flex flex-wrap items-center gap-1.5">
                <input
                  type="text"
                  value={newCheck}
                  disabled={disabled}
                  onChange={(e) => setNewCheck(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      addCheck();
                    }
                  }}
                  placeholder="Add verification command"
                  aria-label="Add verification command"
                  className="min-w-0 flex-1 basis-44 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 font-mono text-[11.5px] text-[var(--fg)] outline-none placeholder:font-sans placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)]"
                />
                <button
                  type="button"
                  disabled={disabled || !newCheck.trim()}
                  onClick={addCheck}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-1.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-50"
                >
                  <Plus className="h-3.5 w-3.5" /> Add
                </button>
              </div>
            )}
          </div>
        )}

        {plan.open_questions.length > 0 && (
          <div className="space-y-1.5 rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3 py-2.5">
            <div className="flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.04em] text-[var(--fg-subtle)]">
              <HelpCircle className="h-3.5 w-3.5" aria-hidden="true" />
              <span>Open questions</span>
            </div>
            <ul className="list-disc space-y-1 pl-4 text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
              {plan.open_questions.map((question, i) => (
                <li key={i} className="[overflow-wrap:anywhere]"><CodeText text={question} /></li>
              ))}
            </ul>
          </div>
        )}

        {error && (
          <p role="alert" className="whitespace-pre-wrap rounded-lg border border-[var(--danger)]/35 bg-[var(--danger)]/10 px-3 py-2 text-[12px] text-[var(--danger)]">
            {error}
          </p>
        )}

        {showFooter && (
          <div className="space-y-2.5 border-t border-[var(--border)] pt-3">
            {reviseOpen && (
              <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-2.5">
                <textarea
                  data-plan-revise-input="true"
                  rows={2}
                  value={reviseFeedback}
                  disabled={disabled}
                  onChange={(e) => setReviseFeedback(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && reviseFeedback.trim()) {
                      e.preventDefault();
                      void handleRevise();
                    }
                  }}
                  placeholder="What should change in this plan?"
                  aria-label="Revision feedback"
                  className="w-full resize-y rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-2 text-[12.5px] leading-relaxed text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)]"
                />
                <div className="flex flex-wrap items-center justify-end gap-2">
                  <button
                    type="button"
                    disabled={disabled}
                    onClick={() => {
                      setReviseOpen(false);
                      setReviseFeedback("");
                    }}
                    className="rounded-lg px-2.5 py-1.5 text-[12px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50"
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    data-plan-revise-submit="true"
                    disabled={disabled || !reviseFeedback.trim()}
                    onClick={() => void handleRevise()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 py-1.5 text-[12px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
                  >
                    {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                    Send revision
                  </button>
                </div>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-end gap-2">
              <button
                type="button"
                data-plan-revise-toggle="true"
                disabled={disabled}
                onClick={() => setReviseOpen((open) => !open)}
                className="inline-flex items-center justify-center rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-2 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-50"
              >
                Change the plan
              </button>
              <button
                type="button"
                data-plan-approve="true"
                disabled={disabled || checkedCount === 0}
                onClick={() => void handleApprove()}
                className="inline-flex items-center justify-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-2 text-[12px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
              >
                {disabled ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Check className="h-3.5 w-3.5" />
                )}
                Approve &amp; build
              </button>
            </div>
          </div>
        )}
      </div>
    </section>
  );
}
