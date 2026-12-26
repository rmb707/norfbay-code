import { AlertTriangle, Check, ChevronDown, Container, ShieldCheck, ShieldOff, WifiOff, type LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import type { SandboxMode, SandboxStatus } from "../types";
import { Tooltip } from "./Tooltip";

interface SandboxChoice {
  mode: SandboxMode;
  label: string;
  hint: string;
  icon: LucideIcon;
}

const CHOICES: SandboxChoice[] = [
  { mode: "workspace_write", label: "Workspace", hint: "Writes only in this project and can't read your keys", icon: ShieldCheck },
  { mode: "workspace_write_offline", label: "Offline", hint: "The same, and no network for commands", icon: WifiOff },
  { mode: "off", label: "Sandbox off", hint: "Commands can do what you can do on this computer", icon: ShieldOff },
];

export const sandboxLabel = (mode: SandboxMode) => CHOICES.find((choice) => choice.mode === mode)!.label;

/** What can be chosen: what this computer can enforce, and what is on now. The hints say what the agent of the chat makes of it. */
export function sandboxChoices(now: SandboxMode, status?: SandboxStatus | null, driver?: string): SandboxChoice[] {
  const possible = ({ mode }: SandboxChoice) =>
    mode === "off" || mode === now || (mode === "workspace_write" ? status?.available : status?.supports_network_offline);
  const usesModel = driver === undefined || driver === "open_ai_compat" || driver === "anthropic_api";
  return CHOICES.filter(possible).map((choice) => {
    if (choice.mode === "workspace_write" && !usesModel) {
      const keychain = status?.backend === "seatbelt" && driver !== "codex_cli" ? ". If that is only in the keychain, they can read and change the rest there too" : "";
      return { ...choice, hint: `Writes only in this project. Commands can't read your keys, but they can read the sign-in of this agent${keychain}` };
    }
    if (choice.mode === "workspace_write_offline" && !usesModel) {
      return { ...choice, hint: "This agent needs the internet and won't start with it" };
    }
    return choice;
  });
}

export function sandboxStatusSummary(status?: SandboxStatus | null): string {
  if (!status) return "Checking…";
  if (!status.available) return `Not available here: ${status.reason ?? "this system has none"}. With it on, commands don't run`;
  return status.reason ? `${status.backend_label}: ${status.reason}` : `Enforced by ${status.backend_label}`;
}

/** Databases and other programs of this computer that agents of the project may use though they are in the sandbox. */
function LocalPorts({ ports, onChange }: { ports: number[]; onChange: (ports: number[]) => void }) {
  const saved = ports.join(", ");
  const [text, setText] = useState(saved);
  useEffect(() => setText(saved), [saved]);
  const save = () => {
    const named = (text.match(/\d+/g) ?? []).map(Number).filter((port) => port > 0 && port < 65_536);
    const next = [...new Set(named)].sort((a, b) => a - b);
    setText(next.join(", "));
    if (next.join(", ") !== saved) onChange(next);
  };
  return (
    <label className="mt-1 block border-t border-[var(--border)] px-2.5 pt-2 pb-1">
      <span className="flex items-center gap-2">
        <span className="min-w-0 flex-1 font-medium text-[var(--fg)]">Local ports</span>
        <input
          data-sandbox-ports="true"
          inputMode="numeric"
          autoComplete="off"
          value={text}
          placeholder="None"
          onChange={(e) => setText(e.target.value)}
          onBlur={save}
          onKeyDown={(e) => e.key === "Enter" && save()}
          className="w-32 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1 text-right text-[11px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)]"
        />
      </span>
      <span className="mt-1 block text-[11px] text-[var(--fg-muted)]">
        Programs on this computer that agents may use in this project, such as 5432 for a database. Servers they start themselves always work
      </span>
    </label>
  );
}

/** For a chat that doesn't work on this computer, where the sandbox is. */
export function HeldElsewhere({ inContainer }: { inContainer: boolean }) {
  const Icon = inContainer ? Container : ShieldOff;
  const label = inContainer ? "Container" : "No sandbox";
  const hint = inContainer
    ? "The container holds the agent of this chat, so it needs no sandbox"
    : "This chat works on another computer, where the project's sandbox doesn't count. Its agent can do what its account there can do";
  return (
    <Tooltip label={label} hint={hint} side="top">
      <span tabIndex={0} data-held-by={inContainer ? "container" : "nobody"} aria-label={`${label}. ${hint}`} className="nb-composer-pick nb-c-hide-4 cursor-default">
        <Icon className="size-3.5 shrink-0" />
        <span className="nb-c-hide-2">{label}</span>
      </span>
    </Tooltip>
  );
}

/** What commands and agents may reach, for the project or only for the open chat. */
export function SandboxMenu({
  projectMode,
  threadOverride,
  hasThread,
  status,
  driver,
  ports,
  onChangeProject,
  onChangeThread,
  onChangePorts,
}: {
  projectMode: SandboxMode;
  threadOverride?: SandboxMode | null;
  hasThread: boolean;
  status?: SandboxStatus | null;
  /** What runs the chat. */
  driver?: string;
  onChangeProject: (mode: SandboxMode) => void;
  onChangeThread?: (mode: SandboxMode | null) => void;
  /** Ports of this computer that agents of the project may use. */
  ports: number[];
  onChangePorts: (ports: number[]) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const canScopeThread = hasThread && Boolean(onChangeThread);
  const [scope, setScope] = useState<"project" | "thread">(() =>
    canScopeThread && threadOverride != null ? "thread" : "project",
  );

  useEffect(() => {
    if (!open) setScope(canScopeThread && threadOverride != null ? "thread" : "project");
  }, [open, canScopeThread, threadOverride]);

  const activeScope = canScopeThread ? scope : "project";
  const effectiveMode: SandboxMode = threadOverride ?? projectMode;
  const selectedMode: SandboxMode = activeScope === "thread" ? effectiveMode : projectMode;
  const label = sandboxLabel(effectiveMode);
  const now = sandboxChoices(effectiveMode, status, driver).find((choice) => choice.mode === effectiveMode)!;
  const unavailable = Boolean(status && effectiveMode !== "off" && !(effectiveMode === "workspace_write" ? status.available : status.supports_network_offline));
  const TriggerIcon = unavailable ? AlertTriangle : now.icon;
  const quiet = effectiveMode !== "workspace_write_offline" && threadOverride == null && !unavailable;
  const where = threadOverride != null ? " in this chat" : "";
  const hint = unavailable ? `Commands won't run, because this computer can't enforce it. ${status?.reason ?? ""}` : now.hint;
  const toneClass = open
    ? "nb-composer-pick-open"
    : unavailable
      ? "bg-[var(--warning)]/12 text-[var(--warning)] hover:text-[var(--warning)]"
      : quiet
        ? ""
        : "bg-[var(--accent-soft)] text-[var(--accent)] hover:text-[var(--accent)]";

  return (
    <div ref={wrapRef} className={`relative inline-flex shrink-0 ${quiet ? "nb-c-hide-4" : "nb-c-hide-8"}`}>
      <Tooltip label={`Sandbox: ${label}${where}`} hint={hint} tone={unavailable ? "warning" : undefined} side="top" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          aria-label={`Sandbox: ${label}${where}${unavailable ? ", not available on this computer" : ""}`}
          aria-haspopup="listbox"
          aria-expanded={open}
          data-sandbox-control={effectiveMode}
          data-sandbox-available={status ? String(status.available) : "unknown"}
          data-sandbox-override={threadOverride ? "true" : "false"}
          onClick={() => setOpen(!open)}
          className={`nb-composer-pick touch:justify-center ${toneClass}`}
        >
          <TriggerIcon className="size-3.5 shrink-0" />
          <span className={`max-w-32 truncate ${quiet ? "nb-c-hide-2" : "nb-c-hide-4"}`}>{label}</span>
          <ChevronDown
            className={`nb-c-hide-1 size-2.5 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`}
          />
        </button>
      </Tooltip>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="listbox"
          aria-label="Sandbox"
          className="nb-pop nb-glass-popover absolute bottom-full left-0 z-50 mb-2 max-h-[min(480px,60vh)] w-[284px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-y-auto rounded-2xl p-1.5 text-xs"
        >
          {canScopeThread && (
            <div
              role="presentation"
              className="mb-1.5 flex items-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface-hover)]/50 p-0.5"
            >
              <button
                type="button"
                data-sandbox-scope="project"
                aria-pressed={activeScope === "project"}
                onClick={() => setScope("project")}
                className={`flex-1 rounded-[9px] px-2 py-1 text-[11px] font-medium transition-colors ${
                  activeScope === "project"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                }`}
              >
                Project
              </button>
              <button
                type="button"
                data-sandbox-scope="thread"
                aria-pressed={activeScope === "thread"}
                onClick={() => setScope("thread")}
                className={`flex-1 rounded-[9px] px-2 py-1 text-[11px] font-medium transition-colors ${
                  activeScope === "thread"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                }`}
              >
                This chat
              </button>
            </div>
          )}
          {sandboxChoices(selectedMode, status, driver).map((item) => {
            const ChoiceIcon = item.icon;
            const picked = item.mode === selectedMode;
            return (
              <button
                key={item.mode}
                type="button"
                role="option"
                aria-selected={picked}
                data-sandbox-option={item.mode}
                onClick={() => {
                  if (activeScope === "thread" && onChangeThread) {
                    onChangeThread(item.mode);
                  } else {
                    onChangeProject(item.mode);
                  }
                  setOpen(false);
                  triggerRef.current?.focus();
                }}
                className="nb-menu-row"
              >
                <ChoiceIcon className="size-4 shrink-0 text-[var(--fg-muted)]" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium text-[var(--fg)]">{item.label}</span>
                  <span className="line-clamp-3 text-[11px] text-[var(--fg-muted)]">{item.hint}</span>
                </span>
                {picked && <Check className="size-3.5 shrink-0 text-[var(--accent)]" />}
              </button>
            );
          })}
          {threadOverride != null && onChangeThread && (
            <div role="presentation" className="mt-1 border-t border-[var(--border)] pt-1">
              <button
                type="button"
                data-sandbox-reset="true"
                onClick={() => {
                  onChangeThread(null);
                  setOpen(false);
                  triggerRef.current?.focus();
                }}
                className="nb-menu-row text-[var(--fg-muted)] hover:text-[var(--fg)]"
              >
                <span className="min-w-0 flex-1 truncate text-[11.5px] font-medium">
                  Same as the project ({sandboxLabel(projectMode)})
                </span>
              </button>
            </div>
          )}
          {effectiveMode === "workspace_write" && <LocalPorts ports={ports} onChange={onChangePorts} />}
          <div
            role="presentation"
            data-sandbox-backend="true"
            className={`mt-1 flex items-center gap-1.5 border-t border-[var(--border)] px-2.5 pt-2 pb-1 text-[11px] ${
              status && !status.available ? "text-[var(--warning)]" : "text-[var(--fg-subtle)]"
            }`}
          >
            {status && !status.available && <AlertTriangle className="size-3 shrink-0" />}
            <span className="min-w-0">{sandboxStatusSummary(status)}</span>
          </div>
        </div>
      )}
    </div>
  );
}
