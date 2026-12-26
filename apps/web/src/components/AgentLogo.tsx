import { Compass, Cpu, Globe, Infinity as Endless, ShieldCheck, type LucideIcon } from "lucide-react";
import { logoOf } from "../codingAgents";
import type { ProviderInstanceConfig } from "../types";
import { MakerMark, makerOf } from "./MakerMark";
import { NorfBayMonogram } from "./NBCodeLogo";

/** The agent's logo in the colour of the text around it, or its first letter when it has none. */
export function AgentLogo({ id, name, has = true, className = "size-4" }: { id: string; name: string; has?: boolean; className?: string }) {
  if (!has) {
    return (
      <span aria-hidden className={`grid shrink-0 place-items-center rounded-[25%] bg-[var(--surface-active)] ${className}`}>
        <span className="text-[10px] leading-none font-semibold uppercase">{name.trim()[0]}</span>
      </span>
    );
  }
  const logo = `url("${logoOf(id)}") center / contain no-repeat`;
  return <span aria-hidden data-agent-logo={id} style={{ mask: logo, WebkitMask: logo }} className={`shrink-0 bg-current ${className}`} />;
}

/** One maker can be set up several times, each with an id of its own. */
const LOGO_OF_DRIVER: Record<string, string> = {
  claude_cli: "claude-code",
  codex_cli: "codex",
  cursor_cli: "cursor",
  antigravity_acp: "antigravity",
  grok_acp: "grok-cli",
  muse_cli: "muse",
};

/** Providers that are a way of working and not one company's. */
const SIGN_OF_PROVIDER: Record<string, LucideIcon> = {
  "fleet-local": Cpu,
  "persistent-orchestrator": Endless,
  "frontier-orchestrator": Compass,
  "fleet-trustedrouter": ShieldCheck,
};

/** The logo of the agent or company behind a provider, or a sign for what it is. */
export function ProviderLogo({
  provider,
  className = "size-4",
}: {
  provider: Pick<ProviderInstanceConfig, "id" | "display_name" | "driver" | "base_url">;
  className?: string;
}) {
  const id = provider.driver === "acp_agent" ? provider.id : LOGO_OF_DRIVER[provider.driver];
  // An agent that isn't from the public list was given an id that starts like this.
  if (id) return <AgentLogo id={id} name={provider.display_name} has={!id.startsWith("custom-")} className={className} />;
  const Sign = SIGN_OF_PROVIDER[provider.id];
  if (Sign) return <Sign aria-hidden data-provider-sign={provider.id} className={`shrink-0 ${className}`} />;
  if (provider.id === "nbrouter") {
    return (
      <span aria-hidden data-provider-sign="nbrouter" className={`grid shrink-0 place-items-center ${className}`}>
        <NorfBayMonogram className="w-full" />
      </span>
    );
  }
  const maker = makerOf(`${provider.id} ${provider.base_url ?? ""} ${provider.display_name}`.replaceAll("/", " "));
  return maker ? <MakerMark maker={maker} className={className} /> : <Globe aria-hidden data-provider-sign="other" className={`shrink-0 ${className}`} />;
}
