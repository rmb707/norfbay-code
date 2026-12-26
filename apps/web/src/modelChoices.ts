import { formatModelLabel, sanitizeModelId } from "./modelLabels";
import type { DiscoveredModel, ModelGovernanceConfig, ProviderInstanceConfig } from "./types";

/** A model to run on. An empty `effort` leaves it to the model's default. */
export interface ModelRoute {
  provider_id: string;
  model: string;
  effort: string;
}

type Governance = ModelGovernanceConfig | null | undefined;

export function modelIsAllowed(gov: Governance, providerId: string, modelId: string): boolean {
  const id = modelId.toLowerCase();
  const key = `${providerId.toLowerCase()}::${id}`;
  return !gov?.disabled_models.some((entry) => entry.toLowerCase() === id || entry.toLowerCase() === key);
}

export function effortIsAllowed(gov: Governance, effort: string): boolean {
  return !gov?.disabled_efforts.some((entry) => entry.toLowerCase() === effort.toLowerCase());
}

/** The longest reply a model may write, in tokens, when one is set for it or for its whole provider. */
export function replyLimit(gov: Governance, providerId: string, modelId: string): number | null {
  const limits = Object.entries(gov?.max_output_tokens_by_model ?? {}).filter(([, tokens]) => tokens > 0);
  const find = (key: string) => limits.find(([k]) => k.toLowerCase() === key.toLowerCase())?.[1];
  return find(`${providerId}::${sanitizeModelId(modelId)}`) ?? find(`${providerId}::*`) ?? null;
}

/** What the provider reported, or its configured models until that has loaded. */
export function modelsOf(
  provider: ProviderInstanceConfig | undefined,
  discovered: DiscoveredModel[] | undefined,
): DiscoveredModel[] {
  if (discovered?.length) return discovered;
  const ids = provider?.allowed_models.length ? provider.allowed_models : [provider?.default_model];
  return ids.flatMap((id) =>
    id ? [{ id: sanitizeModelId(id), name: formatModelLabel(id), reasoning_efforts: [] }] : [],
  );
}

/** The provider's default model, or its first allowed one. */
export function defaultRoute(
  provider: ProviderInstanceConfig,
  discovered: DiscoveredModel[] | undefined,
  gov: Governance,
): ModelRoute {
  const preferred = sanitizeModelId(provider.default_model);
  const allowed = modelsOf(provider, discovered).filter((m) => modelIsAllowed(gov, provider.id, m.id));
  const model = allowed.find((m) => m.id === preferred)?.id ?? allowed[0]?.id ?? preferred;
  return { provider_id: provider.id, model, effort: "" };
}

/**
 * A model that isn't taken yet: from another provider when one can answer, else another one of the same provider.
 * An orchestrator is left out, because it would choose one of the others itself.
 */
export function freeRoute(
  { providers, modelsByProvider, governance }: { providers: ProviderInstanceConfig[]; modelsByProvider: Record<string, DiscoveredModel[]>; governance: Governance },
  signedIn: Record<string, boolean | null>,
  taken: ModelRoute[],
): ModelRoute | undefined {
  const routes = providers
    .filter((p) => p.enabled && p.provider_tier !== "orchestrator" && signedIn[p.id] !== false)
    .flatMap((p) => {
      const usual = defaultRoute(p, modelsByProvider[p.id], governance);
      const others = modelsOf(p, modelsByProvider[p.id]).filter((m) => m.id !== usual.model && modelIsAllowed(governance, p.id, m.id));
      return [usual, ...others.map((m) => ({ ...usual, model: m.id }))];
    })
    .filter((route) => !taken.some((one) => one.provider_id === route.provider_id && one.model === route.model));
  // An agent that doesn't say whether it is signed in comes last.
  const sure = routes.filter((route) => signedIn[route.provider_id] !== null);
  return sure.find((route) => !taken.some((one) => one.provider_id === route.provider_id)) ?? sure[0] ?? routes[0];
}
