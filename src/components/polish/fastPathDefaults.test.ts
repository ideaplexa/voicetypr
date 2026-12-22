import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { AIProviderModel } from "@/types/providers";
import {
  fetchPersistedNativeReasoning,
  resolveFastRecommendedModel,
} from "@/components/polish/fastPathDefaults";
import { selectFastDefaultModel } from "@/components/polish/agentCli";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const model = (id: string, extra: Partial<AIProviderModel> = {}): AIProviderModel => ({
  id,
  name: id,
  recommended: false,
  ...extra,
});

describe("fastPathDefaults", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("selects recommended && smallFast -> smallFast -> recommended -> first model", () => {
    expect(
      selectFastDefaultModel([
        model("gpt-6.1-sol", { recommended: true, smallFast: false }),
        model("gpt-5-mini", { recommended: false, smallFast: true }),
        model("gpt-6-luna", { recommended: true, smallFast: true }),
      ])?.id,
    ).toBe("gpt-6-luna");
    expect(
      selectFastDefaultModel([
        model("gpt-6.1-sol", { recommended: true, smallFast: false }),
        model("gpt-5-mini", { recommended: false, smallFast: true }),
      ])?.id,
    ).toBe("gpt-5-mini");
    expect(
      selectFastDefaultModel([
        model("gpt-4o"),
        model("gpt-6.1-sol", { recommended: true }),
      ])?.id,
    ).toBe("gpt-6.1-sol");
    expect(selectFastDefaultModel([model("gpt-4o")])?.id).toBe("gpt-4o");
    expect(selectFastDefaultModel([])).toBeNull();
  });

  it("fetches models when cache lacks recommended or smallFast entries", async () => {
    const fetchModels = vi.fn(async () => [
      model("claude-sonnet-5-5", { recommended: true, smallFast: false }),
      model("claude-haiku-5-5", { recommended: true, smallFast: true }),
    ]);

    const picked = await resolveFastRecommendedModel(
      "anthropic",
      () => [model("claude-opus-4-6")],
      fetchModels,
    );
    expect(fetchModels).toHaveBeenCalledWith("anthropic");
    expect(picked?.id).toBe("claude-haiku-5-5");
  });

  it("auto-selects a concrete agent CLI model before falling back to the CLI default", async () => {
    const picked = await resolveFastRecommendedModel(
      "pi",
      () => [model("", { cliDefault: true, recommended: true }), model("openai/gpt-6-luna")],
      vi.fn(async () => []),
    );
    expect(picked?.id).toBe("openai/gpt-6-luna");

    const defaultOnly = await resolveFastRecommendedModel(
      "agy",
      () => [model("", { cliDefault: true, recommended: true })],
      vi.fn(async () => []),
    );
    expect(defaultOnly?.id).toBe("");
    expect(defaultOnly?.cliDefault).toBe(true);
  });

  it("fetches agent CLI models when the cache has only the blank default row", async () => {
    const fetchModels = vi.fn(async () => [
      model("", { cliDefault: true, recommended: true }),
      model("gemini-helium-high"),
      model("gemini-helium-low"),
    ]);
    const picked = await resolveFastRecommendedModel(
      "agy",
      () => [model("", { cliDefault: true, recommended: true })],
      fetchModels,
    );
    expect(fetchModels).toHaveBeenCalledWith("agy");
    expect(picked?.id).toBe("gemini-helium-low");
  });

  it("reads persisted native reasoning fail-softly and skips non-native providers", async () => {
    vi.mocked(invoke).mockResolvedValueOnce({
      enabled: true,
      provider: "openai",
      model: "gpt-6-luna",
      hasApiKey: true,
      reasoningByProvider: { openai: "none" },
    });
    expect(await fetchPersistedNativeReasoning("openai")).toBe("none");
    expect(invoke).toHaveBeenCalledWith("get_ai_settings_for_provider", {
      provider: "openai",
    });

    vi.mocked(invoke).mockRejectedValueOnce(new Error("boom"));
    expect(await fetchPersistedNativeReasoning("gemini")).toBeUndefined();

    expect(await fetchPersistedNativeReasoning("openrouter")).toBeUndefined();
    expect(invoke).toHaveBeenCalledTimes(2);
  });
});
