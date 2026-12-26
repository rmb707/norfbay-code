import { Loader2, Plus, X } from "lucide-react";
import { useState } from "react";
import { errorText } from "../api";
import { useSignedIn } from "../codingAgents";
import { freeRoute, type ModelRoute } from "../modelChoices";
import { formatProviderName } from "../modelLabels";
import type { CompareTarget } from "../types";
import { Modal } from "./Modal";
import { ModelRouteSelect, type ModelCatalog } from "./ModelRouteSelect";

const MAX_MODELS = 4;

/** Gives one job to 2 to 4 models, each in its own copy of the thread. */
export function CompareModelsDialog({
  prompt: draft,
  current,
  catalog,
  onRun,
  onClose,
}: {
  prompt: string;
  current: ModelRoute;
  catalog: ModelCatalog;
  onRun: (prompt: string, targets: CompareTarget[], verifyCmd?: string) => Promise<void>;
  onClose: () => void;
}) {
  const signedIn = useSignedIn();
  const nextRoute = (taken: ModelRoute[]) => freeRoute(catalog, signedIn, taken) ?? current;
  /** Null until someone chooses: which agents are signed in is only known after a moment. */
  const [chosen, setRoutes] = useState<ModelRoute[] | null>(null);
  const routes = chosen ?? [current, nextRoute([current])];
  const signedOut = catalog.providers.filter((p) => signedIn[p.id] === false && routes.some((r) => r.provider_id === p.id));
  const [prompt, setPrompt] = useState(draft);
  const [verifyCmd, setVerifyCmd] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      await onRun(
        prompt.trim(),
        routes.map((r) => ({
          provider_id: r.provider_id,
          model: r.model,
          ...(r.effort ? { effort: r.effort } : {}),
        })),
        verifyCmd.trim() || undefined,
      );
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  return (
    <Modal title="Compare models" onClose={() => !busy && onClose()} wide>
      <div data-compare-models="true" className="space-y-3 text-xs">
        <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
          Give one job to up to {MAX_MODELS} models. They work at the same time, side by side, each in its own copy of the project. Press Merge
          above the one you like best, and archive the others.
        </p>
        <label className="grid gap-1.5">
          <span className="font-medium">Job</span>
          <textarea
            autoFocus={!draft}
            data-compare-prompt="true"
            rows={3}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== "Enter" || !(e.metaKey || e.ctrlKey) || busy || !prompt.trim()) return;
              e.preventDefault();
              void run();
            }}
            placeholder="For example: checkout feels slow. Find out why and fix it."
            className="max-h-48 min-h-16 w-full resize-y rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 text-[13px] leading-relaxed text-[var(--fg)] outline-none placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] touch:text-base"
          />
        </label>
        <label className="grid gap-1.5">
          <span className="font-medium">Check</span>
          <input
            type="text"
            data-compare-verify-cmd="true"
            value={verifyCmd}
            onChange={(e) => setVerifyCmd(e.target.value)}
            placeholder="A command that shows the job is done, such as npm test (optional)"
            className="w-full rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 font-mono text-[12px] text-[var(--fg)] outline-none placeholder:font-sans placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] touch:text-base"
          />
        </label>
        <div className="space-y-2">
          {routes.map((route, i) => (
            <div key={i} data-compare-row={i} className="flex items-start gap-1.5">
              <ModelRouteSelect
                catalog={catalog}
                value={route}
                onChange={(next) => next && setRoutes(routes.map((r, j) => (j === i ? next : r)))}
              />
              {routes.length > 2 && (
                <button
                  type="button"
                  aria-label={`Remove model ${i + 1}`}
                  onClick={() => setRoutes(routes.filter((_, j) => j !== i))}
                  className="inline-flex h-8 w-7 shrink-0 items-center justify-center rounded-lg text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              )}
            </div>
          ))}
        </div>
        {routes.length < MAX_MODELS && (
          <button
            type="button"
            onClick={() => setRoutes([...routes, nextRoute(routes)])}
            className="inline-flex items-center gap-1 rounded-lg px-2 py-1 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
          >
            <Plus className="h-3.5 w-3.5" /> Add model
          </button>
        )}
        {signedOut.length > 0 && (
          <p data-compare-signed-out="true" className="text-[var(--warning)]">
            {signedOut.map((p) => formatProviderName(p.id, p.display_name)).join(" and ")} {signedOut.length === 1 ? "is" : "are"} signed out. Sign in first, or choose another.
          </p>
        )}
        {error && <p className="whitespace-pre-wrap text-[var(--danger)]">{error}</p>}
        <div className="flex items-center justify-between gap-3 pt-1">
          <p className="text-[11px] text-[var(--fg-subtle)]">
            Every model uses its own subscription or key.
          </p>
          <button
            type="button"
            data-compare-send="true"
            disabled={busy || !prompt.trim()}
            onClick={() => void run()}
            className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-2 font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-60"
          >
            {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            {busy ? "Starting…" : `Send to ${routes.length} models`}
          </button>
        </div>
      </div>
    </Modal>
  );
}
