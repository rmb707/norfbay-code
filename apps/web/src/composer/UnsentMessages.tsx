import { CloudOff } from "lucide-react";
import { useState } from "react";
import { SentMessage } from "../components/SentMessage";
import type { Waiting } from "../outbox";
import { ACTION, WAITING_MESSAGE, WAITING_ROW } from "./QueuedMessages";

/** Messages that found no connection. They stand where they will be, and go out by themselves. */
export function UnsentMessages({ messages, onTry, onEdit, onRemove }: {
  messages: Waiting[];
  /** Left out while the banner about the connection offers the same. */
  onTry?: () => void;
  onEdit: (message: Waiting) => void;
  onRemove: (message: Waiting) => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  if (messages.length === 0) return null;
  return (
    <section aria-label="Messages that wait for a connection" data-unsent-messages="true" className="space-y-2.5">
      {messages.map((message) => (
        <article key={message.id} data-unsent-item="true" aria-label="Message that waits for a connection" className={WAITING_ROW}>
          <div className={WAITING_MESSAGE}>
            <SentMessage content={message.content} open={open === message.id} onToggle={() => setOpen(open === message.id ? null : message.id)} />
          </div>
          <div className="flex shrink-0 items-center gap-0.5 text-[11px] text-[var(--fg-muted)]">
            <button type="button" data-unsent-edit="true" disabled={message.sending} onClick={() => onEdit(message)} className={ACTION}>
              Edit
            </button>
            <button type="button" data-unsent-remove="true" disabled={message.sending} onClick={() => onRemove(message)} className={`${ACTION} hover:text-[var(--danger)]`}>
              Remove
            </button>
          </div>
        </article>
      ))}
      <p role="status" className="flex items-center justify-end gap-1.5 pr-1.5 text-[11.5px] text-[var(--fg-subtle)]">
        <CloudOff aria-hidden="true" className="size-3 shrink-0 text-[var(--warning)]" />
        {messages.every((message) => message.sending)
          ? "Sending…"
          : messages.some((message) => message.held)
            ? "It may have arrived. Look in the thread before you send it again"
            : "Goes out when the connection is back"}
        {messages.some((message) => message.unsaved) && ". Keep this page open until then: the browser has no room to save it"}
        {onTry && (
          <button type="button" data-unsent-try="true" onClick={onTry} className={`${ACTION} whitespace-nowrap font-medium text-[var(--accent)] hover:text-[var(--accent)]`}>
            {messages.some((message) => message.held) ? "Send again" : "Try now"}
          </button>
        )}
      </p>
    </section>
  );
}
