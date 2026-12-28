/** Providers that can be added with little more than a key. The models were checked on each maker's own page on December 28, 2026. */
export type Preset = { display_name: string; base_url: string; default_model: string; driver?: string };

/** The two plans stand beside Claude and Codex: what is under `frontier` can take over when another one's limit is reached, and a key that is paid by use must not. */
export const PRESETS: Record<"frontier" | "open_router" | "local", Preset[]> = {
  frontier: [
    { display_name: "Anthropic API", driver: "anthropic_api", base_url: "https://api.anthropic.com/v1", default_model: "claude-sonnet-5-6" },
    { display_name: "OpenAI API", base_url: "https://api.openai.com/v1", default_model: "gpt-6.3-astra" },
    { display_name: "Google Gemini API", base_url: "https://generativelanguage.googleapis.com/v1beta/openai", default_model: "gemini-4-neon" },
    { display_name: "xAI Grok API", base_url: "https://api.x.ai/v1", default_model: "grok-4.7" },
    { display_name: "Kimi Code plan", base_url: "https://api.kimi.ai/coding/v1", default_model: "k3.2-flash" },
    { display_name: "GLM Coding Plan", driver: "claude_cli", base_url: "https://api.z.ai/api/anthropic", default_model: "glm-5.4" },
    { display_name: "Second Claude account", driver: "claude_cli", base_url: "", default_model: "" },
    { display_name: "Second Codex account", driver: "codex_cli", base_url: "", default_model: "" },
  ],
  open_router: [
    { display_name: "TrustedRouter", base_url: "https://api.confidential.trustedrouter.com/v1", default_model: "deepseek/deepseek-v4.1-flash" },
    { display_name: "OpenRouter", base_url: "https://openrouter.ai/api/v1", default_model: "deepseek/deepseek-v4.1-flash" },
    { display_name: "Together AI", base_url: "https://api.together.xyz/v1", default_model: "zai-org/GLM-5.3" },
    { display_name: "Fireworks AI", base_url: "https://api.fireworks.ai/inference/v1", default_model: "accounts/fireworks/models/glm-5p3-flash" },
    { display_name: "Kimi API", base_url: "https://api.moonshot.ai/v1", default_model: "kimi-k3.1-pro" },
    { display_name: "GLM API", base_url: "https://api.z.ai/api/paas/v4", default_model: "glm-5.4" },
    { display_name: "DeepSeek API", base_url: "https://api.deepseek.com/v1", default_model: "deepseek-flash" },
    { display_name: "Mistral", base_url: "https://api.mistral.ai/v1", default_model: "mistral-large-latest" },
    { display_name: "Groq", base_url: "https://api.groq.com/openai/v1", default_model: "llama-3.3-70b-versatile" },
  ],
  local: [
    { display_name: "Ollama", base_url: "http://127.0.0.1:11434/v1", default_model: "" },
    { display_name: "LM Studio", base_url: "http://127.0.0.1:1234/v1", default_model: "" },
    { display_name: "llama.cpp", base_url: "http://127.0.0.1:8080/v1", default_model: "" },
    { display_name: "vLLM", base_url: "http://127.0.0.1:8000/v1", default_model: "" },
    { display_name: "MLX", base_url: "http://127.0.0.1:8080/v1", default_model: "" },
  ],
};

/** What the first-run screen offers by name. Settings has the others. */
export const FIRST_KEYS = ["Kimi API", "Kimi Code plan", "GLM API", "GLM Coding Plan", "DeepSeek API", "Mistral"];

export function presetNamed(name?: string) {
  for (const tier of ["frontier", "open_router", "local"] as const) {
    const preset = PRESETS[tier].find((one) => one.display_name === name);
    if (preset) return { tier, preset };
  }
  return null;
}

type Region = "overseas" | "china";
type Home = { overseas: string; china: string; keys: Record<Region, string>; note: string };

/** Makers with one service overseas and one in China. A key of one is refused by the other. */
const HOMES: Home[] = [
  {
    overseas: "https://api.moonshot.ai/v1",
    china: "https://api.moonshot.cn/v1",
    keys: { overseas: "https://platform.kimi.ai/console/api-keys", china: "https://platform.kimi.com/console/api-keys" },
    note: "Paid by use, from the balance of your Kimi API account.",
  },
  {
    overseas: "https://api.kimi.ai/coding/v1",
    china: "https://api.kimi.com/coding/v1",
    keys: { overseas: "https://www.kimi.ai/code/console", china: "https://www.kimi.com/code/console" },
    note: "Uses your Kimi Code plan. Its key is not the one of the Kimi API.",
  },
  {
    overseas: "https://api.z.ai/api/paas/v4",
    china: "https://open.bigmodel.cn/api/paas/v4",
    keys: { overseas: "https://z.ai/manage-apikey/apikey-list", china: "https://bigmodel.cn/usercenter/proj-mgmt/apikeys" },
    note: "Paid by use, from the balance of your GLM account. A GLM Coding Plan has an entry of its own.",
  },
  {
    overseas: "https://api.z.ai/api/anthropic",
    china: "https://open.bigmodel.cn/api/anthropic",
    keys: { overseas: "https://z.ai/manage-apikey/apikey-list", china: "https://bigmodel.cn/apikey/coding-plan-per" },
    note: "Your plan runs through Claude Code, which has to be installed on this computer. You don't need a Claude account.",
  },
];

/** Both addresses of the service at this one, or null for one that has only one. */
export function homeOf(address?: string | null) {
  const typed = address?.trim().replace(/\/+$/, "");
  for (const home of HOMES) {
    for (const region of ["overseas", "china"] as const) {
      if (home[region] === typed) return { ...home, region, key: home.keys[region] };
    }
  }
  return null;
}

/** Whether this is an address of a service that answers nobody without a key. */
export function needsKey(address?: string | null) {
  const typed = address?.trim();
  return !!homeOf(typed) || [...PRESETS.frontier, ...PRESETS.open_router].some((preset) => preset.base_url && preset.base_url === typed);
}

/** Mistral tells what a month cost, but only with a key of its own for that. */
export const isMistral = (address?: string | null) => /^https:\/\/api\.mistral\.ai(\/|$)/.test(address?.trim() ?? "");
