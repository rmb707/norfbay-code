// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { describe, expect, test } from "bun:test";
import { FIRST_KEYS, homeOf, isMistral, needsKey, PRESETS, presetNamed } from "../components/providerPresets";

describe("provider presets", () => {
  test("each has a name of its own, and what the first screen offers is there", () => {
    const names = Object.values(PRESETS).flat().map((preset) => preset.display_name);
    expect(new Set(names).size).toBe(names.length);
    expect(FIRST_KEYS.filter((name) => !presetNamed(name))).toEqual([]);
    expect(presetNamed("Spending limits")).toBeNull();
    expect(presetNamed()).toBeNull();
  });

  test("a key goes to the maker over https", () => {
    for (const { base_url } of [...PRESETS.frontier, ...PRESETS.open_router]) if (base_url) expect(base_url).toStartWith("https://");
  });

  test("a service in two places leads from one to the other and back", () => {
    for (const name of ["Kimi API", "Kimi Code plan", "GLM API", "GLM Coding Plan"]) {
      const home = homeOf(presetNamed(name)?.preset.base_url)!;
      expect(home.region).toBe("overseas");
      const other = homeOf(` ${home.china}/ `)!;
      expect(other.region).toBe("china");
      expect(other.overseas).toBe(home.overseas);
      expect(needsKey(home.china)).toBe(true);
    }
    expect(homeOf("https://api.deepseek.com/v1")).toBeNull();
    expect(homeOf("https://api.moonshot.ai.example.com/v1")).toBeNull();
    expect(needsKey("http://127.0.0.1:11434/v1")).toBe(false);
    expect(needsKey("")).toBe(false);
  });

  test("only Mistral itself is asked for what a month cost", () => {
    expect(isMistral(presetNamed("Mistral")?.preset.base_url)).toBe(true);
    expect(isMistral("https://api.mistral.ai.example.com/v1")).toBe(false);
    expect(isMistral("http://api.mistral.ai/v1")).toBe(false);
  });

  test("the plan of GLM goes through Claude Code", () => {
    expect(presetNamed("GLM Coding Plan")?.preset.driver).toBe("claude_cli");
  });
});
