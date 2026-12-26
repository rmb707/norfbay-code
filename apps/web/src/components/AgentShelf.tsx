import { useEffect } from "react";
import { Bot } from "lucide-react";
import { openAgents, useCodingAgents, useShownAgent } from "../codingAgents";
import { SECONDARY } from "./AgentForm";
import { AgentLogo } from "./AgentLogo";
import { SettingsGroup, SettingsRow } from "./SettingsRows";

const nothing = () => {};

/** The way to more agents in Settings. It names the ones that are on this computer and only have to be added. */
export function AgentShelf({ added }: { added: string[] }) {
  const { list, load } = useCodingAgents(nothing);
  const shown = useShownAgent();
  useEffect(() => void load(), [shown === null, added.length]);
  const found = (list?.agents ?? []).filter((a) => a.found);
  const names = found.length > 4 ? [...found.slice(0, 3).map((a) => a.name), `${found.length - 3} more`] : found.map((a) => a.name);
  return (
    <SettingsGroup>
      <SettingsRow
        label={
          <span data-setting="Coding agents" className="flex items-center gap-2">
            {found.length ? found.slice(0, 3).map((a) => <AgentLogo key={a.id} id={a.id} name={a.name} has={a.logo} className="size-3.5 text-[var(--fg-muted)]" />) : <Bot aria-hidden className="size-3.5 text-[var(--fg-muted)]" />}
            {found.length ? `${new Intl.ListFormat("en").format(names)} ${found.length === 1 ? "is" : "are"} on this computer too` : "More coding agents"}
          </span>
        }
        hint={list ? `${list.agents.length} agents to choose from, such as OpenCode, Gemini CLI and Goose` : "OpenCode, Gemini CLI, Goose and many others"}
      >
        <button type="button" onClick={() => openAgents()} className={SECONDARY}>Browse</button>
      </SettingsRow>
    </SettingsGroup>
  );
}
