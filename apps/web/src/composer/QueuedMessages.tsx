import { Clock3 } from "lucide-react";
import { useState } from "react";
import { SentMessage } from "../components/SentMessage";
import type { QueuedThought } from "../types";

export const ACTION =
  "rounded-md px-1.5 py-0.5 transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11 touch:px-2.5";

/** A message that waits, with what can be done about it. */
export const WAITING_ROW = "nb-reveal flex items-center justify-end gap-2 not-touch:flex-row-reverse not-touch:justify-start touch:flex-col touch:items-end touch:gap-1";
export const WAITING_MESSAGE =
  "min-w-0 max-w-[82%] rounded-[22px] border border-dashed border-[var(--border-strong)] px-4 py-3 text-[14.5px] leading-[1.6] text-[var(--fg-muted)]";

/** Messages that go out when the running reply ends, or once the person goes on with a chat they stopped. They stand at the end of the conversation, where they will be. */
export function QueuedMessages({
  queued,
  streaming,
  stopped,
  onSendNow,
  onEdit,
  onRemove,
  onRunInSubagent,
}: {
  queued: QueuedThought[];
  streaming: boolean;
  stopped: boolean;
  onSendNow: () => void;
  onEdit: (message: QueuedThought) => void;
  onRemove: (message: QueuedThought) => void;
  onRunInSubagent: (message: QueuedThought) => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  if (queued.length === 0) return null;
  return (
    <section aria-label="Queued messages" data-queued-tray="true" className="space-y-2.5">
      {queued.map((message) => (
        <article key={message.id} data-queued-item="true" aria-label="Queued message" className={WAITING_ROW}>
          <div className={WAITING_MESSAGE}>
            <SentMessage content={message.content} open={open === message.id} onToggle={() => setOpen(open === message.id ? null : message.id)} />
          </div>
          <div className="flex shrink-0 items-center gap-0.5 text-[11px] text-[var(--fg-muted)]">
            <button type="button" onClick={() => onRunInSubagent(message)} className={ACTION}>
              Give to an agent
            </button>
            <button type="button" data-queued-edit="true" onClick={() => onEdit(message)} className={ACTION}>
              Edit
            </button>
            <button type="button" data-queued-remove="true" onClick={() => onRemove(message)} className={`${ACTION} hover:text-[var(--danger)]`}>
              Remove
            </button>
          </div>
        </article>
      ))}
      <p className="flex items-center justify-end gap-1.5 pr-1.5 text-[11.5px] text-[var(--fg-subtle)]">
        <Clock3 aria-hidden="true" className="size-3" />
        {streaming ? "Queued until this reply ends" : stopped ? "You stopped this chat. This waits until you go on." : "Queued"}
        <button type="button" data-send-queued-now="true" onClick={onSendNow} className={`${ACTION} font-medium text-[var(--accent)] hover:text-[var(--accent)]`}>
          {streaming ? "Steer with it now" : "Send now"}
        </button>
      </p>
    </section>
  );
}
