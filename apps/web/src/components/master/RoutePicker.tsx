import { useState } from "react";
import { defaultRoute, type ModelRoute } from "../../modelChoices";
import { ModelRouteSelect } from "../ModelRouteSelect";
import { PRIMARY } from "../SettingsRows";
import { useDeck } from "./deck";
import { Headroom } from "./Headroom";

/** Another provider and model, with what each plan has left next to it. */
export function RoutePicker({ current, apply, onApply }: { current: ModelRoute; apply: string; onApply: (route: ModelRoute) => void }) {
  const { catalog, providers } = useDeck();
  const [route, setRoute] = useState(current);
  const offered = providers.filter((one) => catalog.providers.some((p) => p.id === one.provider_id && p.enabled));
  const pick = (providerId: string) => {
    const provider = catalog.providers.find((one) => one.id === providerId);
    if (!provider) return;
    catalog.onEnsureModels(providerId);
    setRoute(defaultRoute(provider, catalog.modelsByProvider[providerId], catalog.governance));
  };
  return (
    <div data-route-picker="true" className="space-y-1.5">
      <Headroom providers={offered} chosen={route.provider_id} onPick={pick} />
      <ModelRouteSelect catalog={catalog} value={route} onChange={(next) => next && setRoute(next)} />
      <button type="button" data-route-apply="true" onClick={() => onApply(route)} className={`${PRIMARY} text-[11.5px] touch:min-h-11`}>
        {apply}
      </button>
    </div>
  );
}
