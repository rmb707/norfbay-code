import { Plus, X } from "lucide-react";
import { useEffect, useRef } from "react";
import { chip, FIELD, LABEL } from "../components/formStyles";
import { Tooltip } from "../components/Tooltip";
import type { AutomationStep } from "../types";

const MOST = 10;

/** What the agent does after the first prompt, and where it waits for a yes. */
export function StepFields({ steps, onChange }: { steps: AutomationStep[]; onChange: (steps: AutomationStep[]) => void }) {
  const list = useRef<HTMLOListElement>(null);
  const added = useRef(false);
  useEffect(() => {
    if (!added.current) return;
    added.current = false;
    list.current?.querySelector<HTMLElement>("li:last-child textarea")?.focus();
  }, [steps.length]);
  const put = (at: number, next: Partial<AutomationStep>) => onChange(steps.map((step, i) => (i === at ? { ...step, ...next } : step)));
  return (
    <div className="space-y-2">
      {steps.length > 0 && (
        <ol ref={list} className="space-y-2.5">
          {steps.map((step, i) => (
            <li key={i} data-step={i + 2} className="nb-reveal space-y-1.5 border-l-2 border-[var(--border-strong)] pl-3">
              <div className="flex items-center justify-between gap-2">
                <label htmlFor={`automation-step-${i}`} className={LABEL}>
                  Then, step {i + 2}
                </label>
                <Tooltip label="Remove this step">
                  <button type="button" aria-label={`Remove step ${i + 2}`} onClick={() => onChange(steps.filter((_, at) => at !== i))} className="nb-tool-btn">
                    <X aria-hidden className="h-3.5 w-3.5" />
                  </button>
                </Tooltip>
              </div>
              <textarea
                id={`automation-step-${i}`}
                rows={2}
                value={step.prompt}
                onChange={(e) => put(i, { prompt: e.target.value })}
                placeholder="What the agent should do next"
                className={`${FIELD} w-full resize-y py-2 leading-relaxed`}
              />
              <label className="flex w-fit items-center gap-2 text-[var(--fg)] touch:min-h-11">
                <input type="checkbox" checked={step.ask_first} onChange={(e) => put(i, { ask_first: e.target.checked })} className="accent-[var(--accent)]" />
                Ask me before this step
              </label>
            </li>
          ))}
        </ol>
      )}
      {steps.length < MOST && (
        <button
          type="button"
          onClick={() => {
            added.current = true;
            onChange([...steps, { prompt: "", ask_first: true }]);
          }}
          className={`${chip(false)} -ml-2.5 inline-flex items-center gap-1`}
        >
          <Plus aria-hidden className="h-3.5 w-3.5" /> Add a step
        </button>
      )}
    </div>
  );
}
