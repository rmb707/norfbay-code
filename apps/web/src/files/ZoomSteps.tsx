import { Minus, Plus } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { keysHere } from "../shortcuts";

/** Smaller, how large it is now, and larger. */
export function ZoomSteps({ label, usual, onStep }: { label: string; usual: string; onStep: (step: 1 | -1 | 0) => void }) {
  return (
    <div role="group" aria-label="Zoom" data-zoom={label} className="flex shrink-0 items-center tabular-nums">
      <Tooltip label="Zoom out" shortcut={keysHere("⌘−")} side="bottom">
        <button type="button" data-zoom-out="true" onClick={() => onStep(-1)} className="nb-tool-btn">
          <Minus className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
      <Tooltip label={usual} shortcut={keysHere("⌘0")} side="bottom">
        <button type="button" data-zoom-reset="true" onClick={() => onStep(0)} className="nb-tool-btn min-w-12">
          {label}
        </button>
      </Tooltip>
      <Tooltip label="Zoom in" shortcut={keysHere("⌘+")} side="bottom">
        <button type="button" data-zoom-in="true" onClick={() => onStep(1)} className="nb-tool-btn">
          <Plus className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
    </div>
  );
}
