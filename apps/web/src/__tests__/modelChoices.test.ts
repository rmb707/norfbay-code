// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import { freeRoute } from "../modelChoices";
import type { ProviderInstanceConfig } from "../types";

const provider = (id: string, provider_tier: string, allowed_models: string[]) =>
  ({ id, display_name: id, enabled: true, provider_tier, default_model: allowed_models[0], allowed_models }) as ProviderInstanceConfig;

const catalog = {
  providers: [provider("frontier-orchestrator", "orchestrator", ["auto"]), provider("claude-code", "frontier", ["opus"]), provider("own", "local", ["small", "large"])],
  modelsByProvider: {},
  governance: null,
};
const small = { provider_id: "own", model: "small", effort: "" };

test("the second model of a comparison is one that can answer", () => {
  expect(freeRoute(catalog, { "claude-code": true }, [small])).toEqual({ provider_id: "claude-code", model: "opus", effort: "" });
  expect(freeRoute(catalog, { "claude-code": false }, [small])).toEqual({ provider_id: "own", model: "large", effort: "" });
  expect(freeRoute(catalog, { "claude-code": null }, [small])?.model).toBe("large");
  expect(freeRoute(catalog, { "claude-code": null }, [small, { ...small, model: "large" }])?.model).toBe("opus");
  expect(freeRoute(catalog, { "claude-code": false }, [small, { ...small, model: "large" }])).toBeUndefined();
});
