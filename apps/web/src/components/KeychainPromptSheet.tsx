import { useState, type ClipboardEvent, type FormEvent } from "react";
import { Eye, EyeOff, ExternalLink, ShieldCheck } from "lucide-react";
import { api, errorText } from "../api";
import { projectName } from "../modelLabels";
import { Modal } from "./Modal";
import type { SecretPromptField, SecretPromptRequest } from "../types";

const quietButton =
  "rounded-lg border border-[var(--border-strong)] px-3 py-1.5 text-xs font-medium text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50";

/** Spaces around a copied key are never part of it. A text with several lines is kept exactly. */
export const cleanSecret = (value: string) => (value.includes("\n") ? value : value.trim());

/** One value. A text with several lines, such as a private key, turns the field into a text area. */
export function SecretInput({
  field,
  value,
  autoFocus,
  disabled,
  onChange,
}: {
  field: SecretPromptField;
  value: string;
  autoFocus: boolean;
  disabled: boolean;
  onChange: (value: string) => void;
}) {
  const [shown, setShown] = useState(false);
  const isMasked = field.is_secret !== false && !shown;
  const isLong = value.includes("\n");
  const id = `nb-secret-${field.key}`;
  const shared = {
    id,
    value,
    disabled,
    autoComplete: "off",
    autoCapitalize: "off",
    autoCorrect: "off",
    spellCheck: false,
    placeholder: field.placeholder || (field.is_secret === false ? "" : "Paste it here"),
    className:
      "w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] py-2 pl-3 pr-10 text-[13px] text-[var(--fg)] placeholder-[var(--fg-subtle)] transition focus:border-[var(--accent)] focus:outline-none disabled:opacity-50",
  };
  // A one-line field would silently drop the line breaks, and a private key without them does not work.
  const onPaste = (e: ClipboardEvent<HTMLInputElement>) => {
    const text = e.clipboardData.getData("text/plain");
    if (!text.trim().includes("\n")) return;
    e.preventDefault();
    onChange(text.replace(/\r\n/g, "\n"));
  };

  return (
    <div className="space-y-1.5">
      <label htmlFor={id} className="block text-[12px] font-medium text-[var(--fg)]">
        {field.label}
        {field.env_var && field.env_var !== field.label && (
          <span className="ml-2 font-mono text-[10.5px] font-normal text-[var(--fg-subtle)]">{field.env_var}</span>
        )}
      </label>
      <div className="relative">
        {isLong ? (
          <textarea
            {...shared}
            autoFocus
            rows={5}
            onChange={(e) => onChange(e.target.value)}
            style={isMasked ? ({ WebkitTextSecurity: "disc" } as React.CSSProperties) : undefined}
          />
        ) : (
          <input
            {...shared}
            type={isMasked ? "password" : "text"}
            autoFocus={autoFocus}
            onPaste={onPaste}
            onChange={(e) => onChange(e.target.value)}
          />
        )}
        {field.is_secret !== false && (
          <button
            type="button"
            onClick={() => setShown(!shown)}
            aria-label={shown ? `Hide ${field.label}` : `Show ${field.label}`}
            title={shown ? "Hide" : "Show"}
            className={`nb-inline-target absolute right-0 grid w-9 place-items-center rounded-lg text-[var(--fg-subtle)] transition hover:text-[var(--fg)] touch:w-11 ${isLong ? "top-0 h-9 touch:h-11" : "inset-y-0"}`}
          >
            {shown ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
          </button>
        )}
      </div>
    </div>
  );
}

/** Asks for a key that an agent needs. The value goes to the secret store and never into the chat. */
export function KeychainPromptSheet({
  prompt,
  onNotify,
  onClose,
}: {
  prompt: SecretPromptRequest;
  onNotify: (msg: string) => void;
  onClose: () => void;
}) {
  const [values, setValues] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<"" | "saving" | "declining">("");
  const [error, setError] = useState("");

  const name = prompt.label || prompt.service;
  const fields: SecretPromptField[] = prompt.fields?.length
    ? prompt.fields
    : [{ key: "value", label: name, service: prompt.service, account: prompt.account, env_var: prompt.env_var }];
  // Another project than the one the person looks at can get the key. A field without a variable stays shared.
  const project = prompt.for_project ? projectName(prompt.project_title || "this project") : "";
  const own = project ? fields.filter((field) => field.env_var) : [];
  const shared = fields.filter((field) => !own.includes(field));
  const isComplete = fields.every((field) => (values[field.key] ?? "").trim());

  const answer = async (step: "saving" | "declining", send: () => Promise<unknown>, done: string) => {
    setBusy(step);
    setError("");
    try {
      await send();
      onNotify(done);
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy("");
    }
  };

  const save = (e: FormEvent) => {
    e.preventDefault();
    if (!isComplete || busy) return;
    const payload = Object.fromEntries(fields.map((field) => [field.key, cleanSecret(values[field.key])]));
    void answer("saving", () => api.submitSecretPrompt(prompt.id, payload), `Saved ${name}`);
  };

  return (
    <Modal title={name} onClose={onClose}>
      <form data-keychain-prompt-sheet="true" onSubmit={save} className="space-y-4 text-xs">
        <div className="space-y-2">
          <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
            {prompt.requested_by || "An agent"} needs this
            {own.length > 0 && <> in <span className="font-medium text-[var(--fg)]">{project}</span></>}.{prompt.reason && ` ${prompt.reason}`}
          </p>
          {prompt.portal_url && (
            <button
              type="button"
              title={prompt.portal_url}
              onClick={() => void api.openPath(prompt.portal_url!, false).catch((e) => setError(errorText(e)))}
              className={`inline-flex items-center gap-1.5 ${quietButton}`}
            >
              Get a key
              <ExternalLink className="h-3 w-3" />
            </button>
          )}
        </div>

        {fields.map((field, i) => (
          <SecretInput
            key={field.key}
            field={field}
            value={values[field.key] ?? ""}
            autoFocus={i === 0}
            disabled={Boolean(busy)}
            onChange={(value) => setValues((prev) => ({ ...prev, [field.key]: value }))}
          />
        ))}

        <p className="flex items-start gap-2 text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
          <ShieldCheck className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--success)]" />
          <span>
            {own.length > 0 ? (
              <>
                {shared.length > 0 && `${own.map((field) => field.label).join(", ")}: `}
                Kept for {project}, on the computer NB Code runs on. Its own commands get it from now on.
                {shared.length > 0 && (
                  <> The rest is kept there as <span className="font-mono text-[10.5px]">{[...new Set(shared.map((field) => field.service))].join(", ")}</span>.</>
                )}{" "}
                None of it goes into the chat.
              </>
            ) : (
              <>
                Kept on the computer NB Code runs on, as <span className="font-mono text-[10.5px]">{prompt.service}</span>. It
                goes to the commands that need it, not into the chat.
              </>
            )}
          </span>
        </p>

        {error && (
          <div role="alert" className="rounded-lg border border-[var(--danger)]/40 bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] break-words text-[var(--danger)]">
            {error}
          </div>
        )}

        <div className="flex items-center justify-between gap-2 pt-1">
          <button
            type="button"
            disabled={Boolean(busy)}
            onClick={() =>
              void answer("declining", () => api.cancelSecretPrompt(prompt.id, "Declined by owner"), `Declined ${name}`)
            }
            className={quietButton}
          >
            {busy === "declining" ? "Declining…" : "Decline"}
          </button>
          <div className="flex items-center gap-2">
            <button type="button" title="Keep it waiting in the top bar" onClick={onClose} className={quietButton}>
              Later
            </button>
            <button
              type="submit"
              disabled={!isComplete || Boolean(busy)}
              className="rounded-lg bg-[var(--accent)] px-4 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:brightness-110 disabled:opacity-50"
            >
              {busy === "saving" ? "Saving…" : "Save"}
            </button>
          </div>
        </div>
      </form>
    </Modal>
  );
}
