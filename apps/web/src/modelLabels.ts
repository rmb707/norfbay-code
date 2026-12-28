import { useSyncExternalStore } from "react";
import { reuse } from "./utils/reuse";

const KNOWN_MODEL_LABELS: Record<string, string> = {
  auto: "Auto",
  default: "Default model",
  "local-auto": "Auto · Balanced Cluster",
  "local-coder": "Local Coder · 30B",
  "local-fast": "Local Fast",
  "local-vision": "Local Vision",
  "local-audio": "Local Audio",
  "gemini-4-neon": "Gemini Neon",
  "gemini-4-carbon": "Gemini Carbon",
  "gemini-helium": "Gemini Helium",
  "gemini-4-hydrogen": "Gemini Hydrogen",
  "gemini-pro-orchestrator-neon": "Orchestrator (Neon)",
  "gemini-pro-orchestrator": "Orchestrator (Carbon)",
  "claude-fable-5-2": "Claude Fable 5.2",
  "claude-fable-5-1": "Claude Fable 5.1",
  "claude-fable-5": "Claude Fable 5",
  "claude-opus-5-6": "Claude Opus 5.6",
  "claude-sonnet-5-6": "Claude Sonnet 5.6",
  "claude-opus-5-5": "Claude Opus 5.5",
  "claude-opus-5": "Claude Opus 5",
  "claude-opus-4-8": "Claude Opus 4.8",
  "claude-opus-4-7": "Claude Opus 4.7",
  "claude-opus-4-6": "Claude Opus 4.6",
  "claude-sonnet-5-5": "Claude Sonnet 5.5",
  "claude-sonnet-5": "Claude Sonnet 5",
  "claude-sonnet-4-6": "Claude Sonnet 4.6",
  "claude-haiku-5-5": "Claude Haiku 5.5",
  "claude-haiku-4-5-20251001": "Claude Haiku 4.5",
  "claude-haiku-4-5": "Claude Haiku 4.5",
  "muse-wonder-1.0": "Muse Wonder 1.0",
  "muse-wonder-full-1.0": "Muse Wonder Full 1.0",
  "muse-ember-1.1": "Muse Ember 1.1",
  "muse-ember-1.0": "Muse Ember 1.0",
  "muse-spark-1.3": "Muse Spark 1.3",
  "muse-spark-1.2": "Muse Spark 1.2",
  "gpt-6.3-astra": "GPT-6.3 Astra",
  "gpt-6.2-astra": "GPT-6.2 Astra",
  "gpt-6.2-sol": "GPT-6.2 Sol",
  "gpt-6.1-sol": "GPT-6.1 Sol",
  "gpt-6.1-terra": "GPT-6.1 Terra",
  "gpt-6-astra": "GPT-6 Astra",
  "gpt-6-sol": "GPT-6 Sol",
  "gpt-6-luna": "GPT-6 Luna",
  "gpt-5.6-sol": "GPT-5.6 Sol",
  "gpt-5.6-terra": "GPT-5.6 Terra",
  "gpt-5.6-luna": "GPT-5.6 Luna",
  "grok-4.7": "Grok 4.7",
  "grok-4.7-high": "Grok 4.7 High",
  "grok-4.7-build-fast": "Grok 4.7 Fast",
  "grok-4.6": "Grok 4.6",
  "grok-4.5": "Grok 4.5",
  "composer-2.5": "Composer 2.5",
  "gemini-3.1-pro": "Gemini 3.1 Pro",
  "kimi-k3": "Kimi K3",
  "kimi-k3.1-pro": "Kimi K3.1 Pro",
  "k3.2-flash": "Kimi K3.2 Flash",
  "glm-5.4": "GLM 5.4",
  "glm-5.3-flash": "GLM 5.3 Flash",
  "glm-5.3": "GLM 5.3",
  "deepseek-flash": "DeepSeek Flash",
  "deepseek-v4-pro": "DeepSeek V4 Pro",
  "mistral-large-latest": "Mistral Large",
  "deepseek-v4.1-flash": "DeepSeek V4.1 Flash",
  "benthecarman/deepseek-v4.1-flash-1214-uncensored": "DeepSeek V4.1 Flash · Maple",
  "deepseek/deepseek-v4.1-flash": "DeepSeek V4.1 Flash",
  "deepseek/deepseek-v4.1-flash-1017": "DeepSeek V4.1 Flash 1017",
  "z-ai/glm-5.3-flash": "GLM 5.3 Flash",
};

/** What the agents someone added call their models. */
let namesOfAgents: Record<string, string> = {};
let own: OwnModels | null = null;
/** Counts what was learned, so that a row knows when to draw its name again. */
let learned = 0;
const listeners = new Set<() => void>();
const tellRows = () => {
  learned += 1;
  listeners.forEach((tell) => tell());
};

export function learnModelNames(names: Record<string, string>) {
  const next = reuse(namesOfAgents, names);
  if (next === namesOfAgents) return;
  namesOfAgents = next;
  tellRows();
}

const subscribe = (tell: () => void) => {
  listeners.add(tell);
  return () => void listeners.delete(tell);
};

/** For what is not drawn again by itself: a name can arrive after the row that shows it. */
export const useModelNames = () => useSyncExternalStore(subscribe, () => learned);

/** The maker's own name of a model. A server of your own that answers for several accounts may put a prefix before it. */
export function sanitizeModelId(raw: string): string {
  const trimmed = (raw || "").trim();
  if (trimmed.startsWith("t3-oauth-claude-claude-")) {
    return "claude-" + trimmed.slice("t3-oauth-claude-claude-".length);
  }
  if (trimmed.startsWith("t3-oauth-claude-")) {
    const rest = trimmed.slice("t3-oauth-claude-".length);
    return rest.startsWith("claude-") ? rest : "claude-" + rest;
  }
  if (trimmed.startsWith("t3-oauth-codex-")) {
    return trimmed.slice("t3-oauth-codex-".length);
  }
  if (trimmed.startsWith("t3-oauth-xai-")) {
    return trimmed.slice("t3-oauth-xai-".length);
  }
  return trimmed;
}

/** Models the owner trained: what their names start with, the letters on their badge and whose they are. */
export interface OwnModels {
  prefix: string;
  badge: string;
  title: string;
}

export function learnOwnModels(models: OwnModels | null | undefined) {
  const next = reuse(own, models?.prefix ? models : null);
  if (next === own) return;
  own = next;
  tellRows();
}

/** What the owner says about this model, when they trained it. */
export const ownModel = (id: string) => (own && id.toLowerCase().startsWith(own.prefix.toLowerCase()) ? own : null);

/** A model on the owner's own machines. The local cluster also hands out subscription models, which are not. */
export const runsOnOwnMachines = (providerId: string, model: string) => providerId === "fleet-local" && (/^local-/i.test(model) || !!ownModel(model));

/** `Acme-30b-tuned` is shown as "ACME 30B Tuned". */
function ownModelName(id: string, { prefix }: OwnModels) {
  const maker = prefix.replace(/-+$/, "").toLowerCase();
  const shown = (word: string) =>
    word.toLowerCase() === maker || /^\d+b$/i.test(word) ? word.toUpperCase() : /^v\d/i.test(word) ? word.toLowerCase() : word[0].toUpperCase() + word.slice(1);
  return id.split("-").filter(Boolean).map(shown).join(" ");
}

export function formatModelLabel(id: string, explicitName?: string): string {
  const cleanId = sanitizeModelId(id);
  const trained = ownModel(cleanId);
  if (trained) return ownModelName(cleanId, trained);
  const direct = KNOWN_MODEL_LABELS[cleanId] ?? KNOWN_MODEL_LABELS[cleanId.toLowerCase()];
  if (direct) return direct;
  if (explicitName && !explicitName.toLowerCase().includes("t3-oauth")) {
    return explicitName;
  }
  const said = namesOfAgents[id];
  if (said) return said;
  const tail = cleanId.split("/").pop() || cleanId;
  if (tail.startsWith("claude-")) {
    const toks = tail.slice("claude-".length).split("-");
    const out: string[] = [];
    for (let i = 0; i < toks.length; i++) {
      const t = toks[i];
      if (/^\d+$/.test(t) && i + 1 < toks.length && /^\d{1,2}$/.test(toks[i + 1])) {
        out.push(`${t}.${toks[i + 1]}`);
        i++;
      } else if (/^\d{8}$/.test(t)) {
        continue;
      } else if (t) {
        out.push(t.charAt(0).toUpperCase() + t.slice(1));
      }
    }
    return `Claude ${out.join(" ")}`;
  }
  return tail;
}

export function formatProviderName(id: string, displayName?: string): string {
  switch (id) {
    case "fleet-local":
      return "Local Cluster";
    case "frontier-orchestrator":
      return "Frontier Orchestrator";
    case "persistent-orchestrator":
      return "Persistent Orchestrator (∞)";
    case "fleet-trustedrouter":
      return displayName || "TrustedRouter";
    case "claude-code":
      return "Claude Code";
    case "codex":
      return "OpenAI Codex";
    case "anthropic-api":
      return "Anthropic API";
    case "openai-api":
      return "OpenAI API";
    case "antigravity":
      return "Antigravity";
    case "muse":
      return "Muse Code";
    case "cursor":
      return "Cursor";
    case "grok":
      return "Grok";
    default:
      return displayName || id;
  }
}

export function formatDriverLabel(driver: string): string {
  switch (driver.trim().toLowerCase()) {
    case "anthropic_api":
    case "anthropicapi":
      return "Anthropic Messages API";
    case "antigravity_acp":
    case "antigravityacp":
      return "Antigravity ACP";
    case "claude_cli":
    case "claudecli":
      return "Claude Code CLI";
    case "codex_cli":
    case "codexcli":
      return "OpenAI Codex CLI";
    case "cursor_cli":
    case "cursorcli":
      return "Cursor Agent CLI";
    case "muse_cli":
    case "musecli":
      return "Muse Code ACP";
    case "grok_acp":
    case "grokacp":
      return "Grok CLI";
    case "acp_agent":
      return "Coding agent";
    case "open_ai_compat":
    case "openaicompat":
      return "OpenAI-compatible API";
    default:
      return driver;
  }
}

/** Project name without the "[Mac]"-style machine suffix some imports carry. */
export function projectName(title: string): string {
  return title.replace(/\s*\[(Mac|Gaming|[A-Z]{2,4})\]\s*$/, "").trim() || title;
}

export function formatDuration(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  if (total < 60) return `${total}s`;
  if (total < 3600) return `${Math.floor(total / 60)}m ${total % 60}s`;
  return `${Math.floor(total / 3600)}h ${Math.floor((total % 3600) / 60)}m`;
}

/** A browser profile's name without the notes its built-in name carries. */
export function browserProfileName(name: string): string {
  return name.replace(/^NB Code /, "").replace(/\s*\(.*\)\s*$/, "") || name;
}
