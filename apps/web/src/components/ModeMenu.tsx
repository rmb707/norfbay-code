import { Bot, Check, ChevronDown, Compass, Hammer, ListChecks, MessageCircleQuestion, UserRoundCog, type LucideIcon } from "lucide-react";
import { Fragment, useEffect } from "react";
import type { CustomAgents } from "../codingAgents";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import type { AgentMode, TurnMode } from "../types";
import { Tooltip } from "./Tooltip";

interface ModeChoice {
  mode: TurnMode;
  /** The agent's name for one of its own modes, or empty. */
  own: string;
  label: string;
  hint: string;
  icon: LucideIcon;
}

const MODES: ModeChoice[] = [
  { mode: "build", own: "", label: "Build", hint: "Does the work", icon: Hammer },
  { mode: "plan", own: "", label: "Plan", hint: "Reads the project and proposes a plan. You start it.", icon: ListChecks },
  { mode: "ask", own: "", label: "Ask", hint: "Answers questions and changes nothing", icon: MessageCircleQuestion },
  { mode: "lead", own: "", label: "Master", hint: "You talk to it alone. It opens threads for the work, hears from them and tells you.", icon: Compass },
];

/** In front of the name of a custom agent. */
const CUSTOM = "agent:";

/** The modes to choose from and the one that is on. One the agent doesn't have any more counts as building. */
export function modeChoices(mode: TurnMode, agentMode: string, offered: AgentMode[] = [], custom?: CustomAgents) {
  const own = offered.map(({ value, name, description }): ModeChoice => ({ mode: "build", own: value, label: name, hint: description, icon: UserRoundCog }));
  if (custom) {
    // The chosen one is there before the agent has said which ones it has.
    const chosen = agentMode.startsWith(CUSTOM) ? [{ value: agentMode, name: agentMode.slice(CUSTOM.length), description: "" }] : [];
    for (const { value, name, description } of custom.agents ?? chosen) own.push({ mode: "build", own: value, label: name, hint: description, icon: Bot });
  }
  return { all: [...MODES, ...own], now: own.find((one) => mode === "build" && one.own === agentMode) ?? MODES.find((one) => one.mode === mode)! };
}

/** What the agent does with the next messages: the work, a plan for it, only answers, or something of its own. */
export function ModeMenu({ all, now, agent, custom, onOpen, onChange }: {
  all: ModeChoice[];
  now: ModeChoice;
  agent: string;
  custom?: CustomAgents;
  onOpen: () => void;
  onChange: (mode: TurnMode, agentMode: string) => void;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  useEffect(() => {
    if (open) onOpen();
  }, [open]);
  const group = (choice?: ModeChoice) => (!choice?.own ? "" : choice.own.startsWith(CUSTOM) ? "Custom agents" : `Only in ${agent}`);
  const { label, hint, icon: Icon } = now;
  const usual = now.mode === "build" && !now.own;

  return (
    <div ref={wrapRef} className={`relative inline-flex shrink-0 ${usual ? "nb-c-hide-4" : "nb-c-hide-10"}`}>
      <Tooltip label={`Mode: ${label}`} hint={hint} side="top" disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          aria-label={`Mode: ${label}`}
          aria-haspopup="listbox"
          aria-expanded={open}
          data-mode-control={now.own || now.mode}
          onClick={() => setOpen(!open)}
          className={`nb-composer-pick touch:justify-center ${open ? "nb-composer-pick-open" : usual ? "" : "bg-[var(--accent-soft)] text-[var(--accent)] hover:text-[var(--accent)]"}`}
        >
          <Icon className="size-3.5 shrink-0" />
          <span className={`max-w-32 truncate ${usual ? "nb-c-hide-2" : "nb-c-hide-4"}`}>{label}</span>
          <ChevronDown className={`nb-c-hide-1 size-2.5 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`} />
        </button>
      </Tooltip>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="listbox"
          aria-label="Mode"
          className="nb-pop nb-glass-popover absolute bottom-full left-0 z-50 mb-2 max-h-[min(480px,60vh)] w-[264px] overflow-y-auto max-w-[calc(100vw/var(--nb-zoom,1)-16px)] rounded-2xl p-1.5 text-xs"
        >
          {all.map((choice, i) => {
            const { icon: ModeIcon, ...of } = choice;
            return (
              <Fragment key={of.own || of.mode}>
                {group(choice) && group(choice) !== group(all[i - 1]) && <div role="presentation" className="px-2.5 pt-2.5 pb-1 text-[11px] font-medium text-[var(--fg-subtle)]">{group(choice)}</div>}
                <button
                  type="button"
                  role="option"
                  aria-selected={choice === now}
                  data-mode-option={of.own || of.mode}
                  onClick={() => {
                    onChange(of.mode, of.own);
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                  className="nb-menu-row"
                >
                  <ModeIcon className="size-4 shrink-0 text-[var(--fg-muted)]" />
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium text-[var(--fg)]">{of.label}</span>
                    {of.hint && <span className="line-clamp-3 text-[11px] text-[var(--fg-muted)]">{of.hint}</span>}
                  </span>
                  {choice === now && <Check className="size-3.5 shrink-0 text-[var(--accent)]" />}
                </button>
              </Fragment>
            );
          })}
          {custom && (custom.error || !custom.agents?.length) && (
            <p role="status" data-custom-agents-note="true" className="px-2.5 pt-2 pb-1.5 text-[11px] text-[var(--fg-subtle)] [overflow-wrap:anywhere]">
              {custom.error || (custom.agents ? "No custom agents here. Add one to .github/agents in this project." : `Asking ${agent} for its custom agents…`)}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
