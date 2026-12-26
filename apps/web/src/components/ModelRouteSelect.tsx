import { useEffect } from "react";
import { defaultRoute, effortIsAllowed, modelIsAllowed, modelsOf, type ModelRoute } from "../modelChoices";
import { EFFORT_DEFAULTS, getNativeEffortOptions } from "../modelEfforts";
import { formatModelLabel, formatProviderName } from "../modelLabels";
import type { DiscoveredModel, ModelGovernanceConfig, ProviderInstanceConfig } from "../types";

export interface ModelCatalog {
  providers: ProviderInstanceConfig[];
  modelsByProvider: Record<string, DiscoveredModel[]>;
  governance: ModelGovernanceConfig | null | undefined;
  onEnsureModels: (providerId: string, describe?: string) => void;
}

const SELECT =
  "h-8 min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-2 text-xs text-[var(--fg)] outline-none focus:border-[var(--accent)]";

/**
 * Provider, model and effort. `emptyLabel` adds a first choice that means "no specific model".
 * With `levelsOnly` there is no effort to choose for a model without levels, not even Persistent.
 */
export function ModelRouteSelect({
  catalog,
  value,
  onChange,
  emptyLabel,
  levelsOnly = false,
}: {
  catalog: ModelCatalog;
  value: ModelRoute | null;
  onChange: (route: ModelRoute | null) => void;
  emptyLabel?: string;
  levelsOnly?: boolean;
}) {
  const { providers, modelsByProvider, governance, onEnsureModels } = catalog;
  const providerId = value?.provider_id ?? "";
  useEffect(() => {
    if (providerId) onEnsureModels(providerId);
  }, [providerId]);

  const choices = providers.filter((p) => p.enabled || p.id === providerId);
  const provider = providers.find((p) => p.id === providerId);
  const models = modelsOf(provider, modelsByProvider[providerId]).filter(
    (m) => m.id === value?.model || modelIsAllowed(governance, providerId, m.id),
  );
  const picked = models.find((m) => m.id === value?.model);
  useEffect(() => {
    if (picked?.undescribed) onEnsureModels(providerId, picked.id);
  }, [providerId, picked?.id, picked?.undescribed]);
  const efforts = value
    ? getNativeEffortOptions(providerId, picked, (id) => id !== "" && effortIsAllowed(governance, id))
    : [];
  // Until the provider has answered, a saved effort counts as one the model has.
  const known = modelsByProvider[providerId]?.some((m) => m.id === value?.model);
  const hasLevels = !known || efforts.some((o) => o.id !== "persistent");
  const effort = value && (hasLevels || efforts.some((o) => o.id === value.effort)) ? value.effort : "";

  return (
    <div className="flex min-w-0 flex-1 flex-wrap gap-1.5">
      <select
        aria-label="Provider"
        value={providerId}
        onChange={(e) => {
          const next = providers.find((p) => p.id === e.target.value);
          onChange(next ? defaultRoute(next, modelsByProvider[next.id], governance) : null);
        }}
        className={`${SELECT} flex-1 basis-32 sm:touch:basis-48`}
      >
        {emptyLabel && <option value="">{emptyLabel}</option>}
        {providerId && !provider && <option value={providerId}>{providerId}</option>}
        {choices.map((p) => (
          <option key={p.id} value={p.id}>
            {formatProviderName(p.id, p.display_name)}
          </option>
        ))}
      </select>
      {value && (
        <>
          <select
            aria-label="Model"
            value={value.model}
            onChange={(e) => onChange({ ...value, model: e.target.value, effort: "" })}
            className={`${SELECT} flex-[2] basis-40`}
          >
            {!picked && <option value={value.model}>{formatModelLabel(value.model)}</option>}
            {models.map((m) => (
              <option key={m.id} value={m.id}>
                {formatModelLabel(m.id, m.name)}
              </option>
            ))}
          </select>
          {(hasLevels || !levelsOnly) && (
            <select
              aria-label="Effort"
              value={effort}
              onChange={(e) => onChange({ ...value, effort: e.target.value })}
              className={`${SELECT} grow basis-32 sm:grow-0 sm:touch:basis-40`}
            >
              <option value="">Default effort</option>
              {effort && !efforts.some((o) => o.id === effort) && (
                <option value={effort}>{EFFORT_DEFAULTS[effort]?.label ?? effort}</option>
              )}
              {efforts.map((o) => (
                <option key={o.id} value={o.id}>
                  {o.label}
                </option>
              ))}
            </select>
          )}
        </>
      )}
    </div>
  );
}
