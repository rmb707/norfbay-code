import { Eraser, Pencil, SquareDashedMousePointer } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import type { Pointing } from "./PointLayer";

const TOOLS = [
  { tool: "select", icon: SquareDashedMousePointer, label: "Select", hint: "Click something or draw a box around it" },
  { tool: "draw", icon: Pencil, label: "Draw", hint: "Draw on the page, then write a note about it" },
  { tool: "erase", icon: Eraser, label: "Erase", hint: "Go over a line to remove it" },
] as const;

/** At the bottom of a page while someone points at it: what the pointer does, and the way out. */
export function PointBar({ pointing: { on, about, tool, lines, choose, pickDrawing }, draws = false, bottom = 16, onDone }: {
  pointing: Pointing;
  /** Someone can draw here, because a picture shows the lines to the agent. */
  draws?: boolean;
  bottom?: number;
  onDone: () => void;
}) {
  if (!on || about) return null;
  return (
    <div style={{ bottom }} className="@container pointer-events-none absolute inset-x-0 flex justify-center">
      <div role="group" aria-label="Mark the page" data-point-bar="true" className="nb-glass-popover pointer-events-auto flex items-center gap-0.5 rounded-full p-1">
        {!draws && (
          <span role="status" className="px-2.5 text-[11px] text-[var(--fg-muted)] touch:text-[12px]">
            <span className="touch:hidden">Click something or draw a box around it</span>
            <span className="not-touch:hidden">Tap something or draw a box</span>
          </span>
        )}
        {draws && TOOLS.map(({ tool: its, icon: Icon, label, hint }) => (
          <Tooltip key={its} label={label} hint={hint}>
            <button type="button" aria-pressed={tool === its} disabled={its === "erase" && lines.length === 0} onClick={() => choose(its)} className="nb-tool-btn !rounded-full !px-2.5">
              <Icon className="h-3.5 w-3.5" />
              <span className="@max-[390px]:hidden">{label}</span>
            </button>
          </Tooltip>
        ))}
        <span aria-hidden="true" className="mx-1 h-4 w-px bg-[var(--border-strong)]" />
        {lines.length > 0 && (
          <button type="button" onClick={pickDrawing} className="h-7 rounded-full bg-[var(--accent)] px-3 text-[11.5px] font-medium text-[var(--accent-fg)] hover:brightness-110">
            Add a note
          </button>
        )}
        <Tooltip label="Done" shortcut="Esc">
          <button type="button" onClick={onDone} className="nb-tool-btn !rounded-full !px-2.5">
            Done
          </button>
        </Tooltip>
      </div>
    </div>
  );
}
