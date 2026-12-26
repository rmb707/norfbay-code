import { Loader2, Play } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { errorText } from "../api";
import { formatMoment } from "../automationSchedule";
import { policyName } from "../components/ComposerDock";
import { chip, FIELD, LABEL } from "../components/formStyles";
import { formatModelLabel } from "../modelLabels";
import type { AutomationDraft } from "../types";
import { type AutomationExample, type AutomationPreview, automationsApi } from "./automations";

const ISSUE = JSON.stringify({ action: "opened", issue: { title: "The page is slow", state: "open" } }, null, 2);

/** What an automation would do with an example, before it's turned on. Nothing starts here. */
export function TryAutomation({
  draft,
  onRun,
}: {
  draft: AutomationDraft;
  /** Starts it with the example. Missing while it isn't saved like this. */
  onRun?: (example: AutomationExample) => Promise<void>;
}) {
  const { kind } = draft.schedule;
  const [example, setExample] = useState<AutomationExample>(kind === "webhook" ? { body: ISSUE, event: "" } : {});
  const [preview, setPreview] = useState<AutomationPreview | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState<"look" | "run" | null>("look");
  const id = useId();
  const asked = JSON.stringify([draft, example]);
  // Typing asks once it pauses. What is on screen stays until the answer is there.
  useEffect(() => {
    let gone = false;
    setBusy("look");
    const timer = setTimeout(() => {
      automationsApi
        .preview(draft, example)
        .then(
          (preview) => !gone && (setPreview(preview), setError("")),
          (e) => !gone && (setPreview(null), setError(errorText(e))),
        )
        .finally(() => !gone && setBusy(null));
    }, 250);
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [asked]);
  const put = (next: AutomationExample) => setExample((prev) => ({ ...prev, ...next }));
  const asks = draft.steps.flatMap((step, i) => (step.ask_first ? [`step ${i + 2}`] : []));
  const then = !draft.steps.length ? ""
    : draft.steps.length === 1 ? ` Step 2 follows${asks.length ? " once you agree" : ""}.`
    : ` ${draft.steps.length} more steps follow.${asks.length ? ` It asks you before ${asks.join(", ").replace(/, ([^,]*)$/, " and $1")}.` : ""}`;
  const section = useRef<HTMLElement>(null);
  const answered = preview !== null || error !== "";
  // It opens below the fields, where it may be out of sight.
  useEffect(() => {
    section.current?.scrollIntoView({ block: "nearest" });
  }, [answered]);

  return (
    <section ref={section} aria-label="Test with an example" data-try-automation="true" className="nb-reveal scroll-mb-16 space-y-3 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/60 p-3.5">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-[13px] font-medium text-[var(--fg)]">Test with an example</h3>
        {busy === "look" && <Loader2 aria-hidden className="h-3.5 w-3.5 text-[var(--fg-subtle)] motion-safe:animate-spin" />}
      </div>

      {kind === "webhook" && (
        <>
          <label className="grid gap-1">
            <span className={LABEL}>What the service would send</span>
            <textarea rows={5} value={example.body} onChange={(e) => put({ body: e.target.value })} spellCheck={false} className={`${FIELD} resize-y py-2 font-mono text-[11px] leading-relaxed`} />
          </label>
          <label className="grid gap-1">
            <span className={LABEL}>Kind of event, if the service names one</span>
            <input value={example.event} onChange={(e) => put({ event: e.target.value })} placeholder="issues" spellCheck={false} className={`${FIELD} h-8 font-mono touch:h-11`} />
          </label>
        </>
      )}
      {(kind === "pull_request" || kind === "issue" || kind === "check_failed") && (
        <label className="flex items-center gap-2">
          <span className={LABEL}>{kind === "issue" ? "Issue number" : "Pull request number"}</span>
          <input
            inputMode="numeric"
            value={example.number ?? ""}
            onChange={(e) => put({ number: Number(e.target.value.replace(/\D/g, "")) || undefined })}
            placeholder="Latest"
            className={`${FIELD} h-8 w-24 tabular-nums touch:h-11`}
          />
        </label>
      )}
      {kind === "files" && (
        <label className="grid gap-1">
          <span className={LABEL}>A file that changes</span>
          <input
            list={id}
            value={example.path ?? ""}
            onChange={(e) => put({ path: e.target.value })}
            placeholder={preview?.files?.some[0] ?? "src/app.ts"}
            spellCheck={false}
            className={`${FIELD} h-8 font-mono touch:h-11`}
          />
          <datalist id={id}>{preview?.files?.some.map((file) => <option key={file} value={file} />)}</datalist>
          {preview?.files && (
            <span className="text-[11px] text-[var(--fg-subtle)]">
              {preview.files.count === 0 ? "No file here matches yet." : `${preview.files.count} file${preview.files.count === 1 ? "" : "s"} in the project match${preview.files.count === 1 ? "es" : ""}.`}
            </span>
          )}
        </label>
      )}
      {kind === "after" && (
        <div role="group" aria-label="How the other one ends" className="flex gap-1.5">
          {([["It finishes", false], ["It fails", true]] as const).map(([label, failed]) => (
            <button key={label} type="button" aria-pressed={(example.failed ?? false) === failed} onClick={() => put({ failed })} className={chip((example.failed ?? false) === failed)}>
              {label}
            </button>
          ))}
        </div>
      )}

      {error && <p role="alert" className="text-[var(--danger)]">{error}</p>}
      {preview && (
        <div className={`space-y-2.5 transition-opacity duration-150 ${busy === "look" ? "opacity-60" : ""}`}>
          <p role="status" className="flex items-baseline gap-2 text-[var(--fg)] [overflow-wrap:anywhere]">
            <span aria-hidden className="h-1.5 w-1.5 shrink-0 -translate-y-px rounded-full" style={{ background: preview.starts ? "var(--success)" : "var(--warning)" }} />
            {preview.times.length > 0
              ? `Starts ${preview.times.map((at) => formatMoment(at).replace(/^To/, "to")).join(", then ")}`
              : preview.starts ? `This starts it: ${preview.why}` : `This doesn't start it. ${preview.why ?? ""}`}
          </p>
          {preview.message !== null && (
            <>
              <p className="leading-relaxed text-[var(--fg-muted)]">
                {draft.thread_mode === "continue" ? "The same thread goes on"
                  : draft.thread_mode === "new" ? "A new thread starts in the project folder"
                  : preview.on_the_pull_requests_branch ? "A thread works in a copy of the pull request's branch"
                  : "A new thread works in its own copy of the project"}
                {" "}with {formatModelLabel(preview.model)}, {policyName(preview.supervision).toLowerCase()}.
                {then}
              </p>
              <div className="space-y-1">
                <p className={LABEL}>What the agent gets</p>
                <pre tabIndex={0} role="region" aria-label="What the agent gets" className="max-h-60 overflow-auto whitespace-pre-wrap rounded-lg bg-[var(--code-bg)] px-3 py-2 font-mono text-[11px] leading-[1.6] text-[var(--fg-muted)] [overflow-wrap:anywhere]">
                  {preview.message}
                </pre>
              </div>
              {onRun && (
                <button
                  type="button"
                  disabled={busy !== null}
                  onClick={() => {
                    setBusy("run");
                    onRun(example).catch((e) => (setError(errorText(e)), setBusy(null)));
                  }}
                  className={`${chip(false)} -ml-2.5 inline-flex items-center gap-1.5`}
                >
                  <Play aria-hidden className="h-3.5 w-3.5" /> Run it once with this
                </button>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}
