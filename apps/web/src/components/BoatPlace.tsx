import { useEffect, useState } from "react";
import { Cloud, Laptop } from "lucide-react";
import { api } from "../api";
import type { Thread } from "../types";
import { Tooltip } from "./Tooltip";

/** The rented machine that the chats of a project share. */
export interface Machine {
  name: string;
  until?: string | null;
  cores?: number | null;
  /** What it is doing before it is ready, or why there is none. */
  note?: string | null;
  ready: boolean;
}

export const ON_BOAT = "boat";

export function machineLine(machine: Machine | null): string {
  if (!machine?.ready) return machine?.note ?? "Starts with your next message";
  const until = machine.until ? new Date(machine.until).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" }) : null;
  return [machine.cores && `${machine.cores} cores`, until && `rented until ${until}`].filter(Boolean).join(", ") || "Ready";
}

/** Where a chat with its own copy works: here, or on a rented machine. */
export function BoatPlace({ thread, canRent, onMove }: { thread: Thread; canRent: boolean; onMove: (to: string) => Promise<void> }) {
  const there = thread.runs_on === ON_BOAT;
  const [machine, setMachine] = useState<Machine | null>(null);
  const [moving, setMoving] = useState(false);

  useEffect(() => {
    if (!there) return;
    let gone = false;
    let timer = 0;
    const look = async () => {
      const now = await api.projectMachine(thread.project_id).catch(() => null);
      if (gone) return;
      setMachine(now);
      timer = window.setTimeout(() => void look(), now?.ready ? 60_000 : 4_000);
    };
    void look();
    return () => {
      gone = true;
      window.clearTimeout(timer);
    };
  }, [there, thread.project_id]);

  if (!there && !canRent) return null;
  const move = async () => {
    setMoving(true);
    await onMove(there ? "" : ON_BOAT).finally(() => setMoving(false));
  };
  return (
    <>
      {there && (
        <Tooltip label="Works on Boat" hint={`${machineLine(machine)}\nBuilds and tests don't slow this computer. Changes come here by themselves.`} side="bottom">
          <span
            data-boat-place="true"
            tabIndex={0}
            className="inline-flex h-6 items-center gap-1.5 rounded-full border border-[var(--accent)]/30 bg-[var(--accent-soft)] px-2.5 text-[11px] font-medium text-[var(--accent)]"
          >
            <Cloud className={`h-3 w-3 shrink-0 ${machine && !machine.ready && machine.note ? "animate-pulse" : ""}`} />
            Boat
          </span>
        </Tooltip>
      )}
      <Tooltip
        label={there ? "Work on this computer" : "Work on Boat"}
        hint={there ? "From the next message on" : "A rented machine does the work from the next message on, so builds and tests don't slow this computer"}
        side="bottom"
      >
        <button type="button" data-boat-move={there ? "here" : "boat"} disabled={moving} onClick={() => void move()} className="nb-tool-btn">
          {there ? <Laptop className="h-3.5 w-3.5" /> : <Cloud className="h-3.5 w-3.5" />}
          {there ? "Move here" : "Boat"}
        </button>
      </Tooltip>
    </>
  );
}
