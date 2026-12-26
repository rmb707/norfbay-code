import { RotateCcw } from "lucide-react";
import { useState } from "react";
import type { ModelRoute } from "../modelChoices";
import { speedForModel } from "../modelEfforts";
import { sanitizeModelId } from "../modelLabels";
import { ActionDialog } from "./ActionDialog";
import { SpeedPart } from "./EffortMenu";
import { ModelRouteSelect, type ModelCatalog } from "./ModelRouteSelect";

/** Chooses the model that answers the same message again. The thread goes on with it. */
export function TryAgain({
  current,
  currentSpeed,
  catalog,
  onRun,
  onClose,
}: {
  current: ModelRoute;
  currentSpeed: string;
  catalog: ModelCatalog;
  onRun: (route: ModelRoute, speed: string) => void;
  onClose: () => void;
}) {
  const [route, setRoute] = useState(current);
  const [speed, setSpeed] = useState(currentSpeed);
  const speedsOf = ({ provider_id, model }: ModelRoute) =>
    catalog.modelsByProvider[provider_id]?.find((m) => sanitizeModelId(m.id) === sanitizeModelId(model))?.speeds ?? [];
  const speeds = speedsOf(route);

  const choose = (next: ModelRoute) => {
    // What costs extra is chosen again for another model.
    if (next.provider_id !== route.provider_id || next.model !== route.model) setSpeed(speedForModel(speed, [], speedsOf(next)));
    setRoute(next);
  };

  return (
    <ActionDialog
      title="Try again with another model"
      icon={<RotateCcw className="h-4 w-4 text-[var(--accent)]" />}
      busy={false}
      onClose={onClose}
      footer={
        <button
          type="button"
          data-try-again-confirm="true"
          onClick={() => {
            onClose();
            onRun(route, speed);
          }}
          className="h-8 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)]"
        >
          Try again
        </button>
      }
    >
      <p className="text-[var(--fg-muted)]">Your message is sent once more, and this thread goes on with the model you choose.</p>
      <ModelRouteSelect catalog={catalog} value={route} onChange={(next) => next && choose(next)} levelsOnly />
      {speeds.length > 0 && <SpeedPart speeds={speeds} value={speed} onChange={setSpeed} />}
    </ActionDialog>
  );
}
