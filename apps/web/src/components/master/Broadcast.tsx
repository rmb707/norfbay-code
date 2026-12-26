import { useState } from "react";
import { ChevronUp, Send } from "lucide-react";
import { errorText } from "../../api";
import { broadcastTargets, within, type ThreadBranch } from "../../led";
import { broadcast } from "../../masterApi";
import type { ModelRoute } from "../../modelChoices";
import type { BroadcastResult, Thread } from "../../types";
import { FIELD, PRIMARY, QUIET, Segmented } from "../SettingsRows";
import { useDeck } from "./deck";
import { RoutePicker } from "./RoutePicker";

const SAID: Record<BroadcastResult["status"], string> = {
  delivered: "Delivered",
  queued: "Waits for its reply to end",
  steered: "Reached it mid-reply",
  rerouted: "Model changed",
  error: "Failed",
};

/** One message or another model for all the threads a leader opened, or for those picked in the list. */
export function Broadcast({ leader, all, onPicking, open, onOpen }: {
  leader: Thread;
  all: ThreadBranch[];
  onPicking: (picking: boolean) => void;
  open: boolean;
  onOpen: (open: boolean) => void;
}) {
  const { picked, onNotify } = useDeck();
  const [draft, setDraft] = useState("");
  const [moving, setMoving] = useState(false);
  const [sending, setSending] = useState(false);
  const [receipt, setReceipt] = useState<BroadcastResult[]>([]);
  const picking = picked !== null;
  const targets = broadcastTargets(all, picked);
  const everyone = broadcastTargets(all, null).length;
  const whom = `${targets.length} thread${targets.length === 1 ? "" : "s"}`;
  const titles = new Map(all.flatMap(within).map((tn) => [tn.thread.id, tn.thread.title]));

  const run = async (content: string | undefined, route?: ModelRoute) => {
    if (!targets.length || sending) return;
    setSending(true);
    try {
      const sent = await broadcast(leader.id, { content, threadIds: targets, route }, (id) => titles.get(id) ?? "Thread");
      setReceipt(sent);
      if (content && !sent.some((one) => one.status === "error")) setDraft("");
      setMoving(false);
    } catch (e) {
      onNotify(`Could not send it: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="shrink-0 border-t border-[var(--border)]/70">
      <button type="button" data-broadcast-toggle="true" aria-expanded={open} onClick={() => onOpen(!open)} className="flex w-full items-center gap-1.5 px-3 py-1.5 text-left text-[11.5px] font-medium text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11 touch:text-[13.5px]">
        Message threads
        <ChevronUp aria-hidden="true" className={`size-3 transition-transform ${open ? "rotate-180" : ""}`} />
      </button>
      {open && (
        <div data-broadcast="true" className="max-h-[45vh] space-y-1.5 overflow-y-auto px-2 pb-2">
          <Segmented
            label="Which threads"
            value={picking ? "picked" : "all"}
            options={[["all", `All ${everyone}`], ["picked", `Picked ${picking ? targets.length : 0}`]]}
            onChange={(value) => onPicking(value === "picked")}
          />
          <form
            className="flex items-end gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              if (draft.trim()) void run(draft.trim());
            }}
          >
            <input data-broadcast-text="true" aria-label={`Message to ${whom}`} placeholder={targets.length ? `Message ${whom}` : "Pick threads in the list"} value={draft} onChange={(e) => setDraft(e.target.value)} className={`${FIELD} flex-1 touch:h-11`} />
            <button type="submit" data-broadcast-send="true" aria-label="Send" disabled={!draft.trim() || !targets.length || sending} className={`${PRIMARY} inline-flex h-8 items-center touch:h-11`}>
              <Send className="size-3.5" />
            </button>
          </form>
          <button type="button" data-broadcast-model="true" aria-expanded={moving} onClick={() => setMoving(!moving)} className={`${QUIET} touch:min-h-11`}>
            Switch their model
          </button>
          {moving && (
            <RoutePicker
              current={{ provider_id: leader.provider_id, model: leader.model, effort: leader.effort }}
              apply={`Move ${whom}`}
              onApply={(route) => void run(undefined, route)}
            />
          )}
          {receipt.length > 0 && (
            <ul data-broadcast-receipt="true" aria-live="polite" className="space-y-0.5 text-[11px]">
              {receipt.map((one) => (
                <li key={one.thread_id} data-receipt={one.status} className="flex gap-2">
                  <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{one.title}</span>
                  <span className={`shrink-0 ${one.status === "error" ? "max-w-[60%] truncate text-[var(--danger)]" : "text-[var(--fg-subtle)]"}`}>
                    {one.status === "error" && one.error ? one.error : SAID[one.status]}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
