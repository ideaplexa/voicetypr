import { describe, expect, it } from "vitest";
import { currentModelFor, selectFastDefaultModel } from "./agentCli";
import type { AIProviderModel } from "@/types/providers";

const model = (id: string, extra: Partial<AIProviderModel> = {}): AIProviderModel => ({
  id,
  name: id,
  recommended: false,
  ...extra,
});

describe("currentModelFor", () => {
  const cli = [model("", { cliDefault: true, recommended: true }), model("openai-codex/gpt-6-luna")];
  const cloud = [model("gpt-6.1-sol", { recommended: true }), model("gpt-6-luna")];

  it("keeps a saved model the provider still lists", () => {
    expect(currentModelFor("pi", "openai-codex/gpt-6-luna", cli)).toBe("openai-codex/gpt-6-luna");
    expect(currentModelFor("openai", "gpt-6-luna", cloud)).toBe("gpt-6-luna");
  });

  it("uses the provider's current default for a saved model it no longer lists", () => {
    expect(currentModelFor("pi", "openai-codex/gpt-5.6-luna", cli)).toBe("");
    expect(currentModelFor("openai", "gpt-5-sol", cloud)).toBe("gpt-6.1-sol");
  });

  it("keeps the saved model while the list hasn't loaded, for a custom endpoint and for Claude Code aliases", () => {
    expect(currentModelFor("pi", "openai-codex/gpt-5.6-luna", [model("", { cliDefault: true })])).toBe(
      "openai-codex/gpt-5.6-luna",
    );
    expect(currentModelFor("openai", "gpt-5-sol", [])).toBe("gpt-5-sol");
    expect(currentModelFor("custom", "my-local-model", cloud)).toBe("my-local-model");
    expect(currentModelFor("claude-code", "haiku", [model("sonnet")])).toBe("haiku");
  });

  it("keeps the saved model for CLIs Polish doesn't resolve", () => {
    expect(currentModelFor("codex", "gpt-5.6-luna", cli)).toBe("gpt-5.6-luna");
    expect(currentModelFor("opencode", "openai/gpt-5.6-luna", cli)).toBe("openai/gpt-5.6-luna");
    expect(currentModelFor("fx", "openai/gpt-5.3-codex", cli)).toBe("openai/gpt-5.3-codex");
    expect(currentModelFor("agy", "gemini-3.6-flash-high", cli)).toBe("gemini-3.6-flash-high");
  });

  it("selects nothing when pi/omp list models but no usable default, so the user picks a latest one", () => {
    const noDefault = [model("openai-codex/gpt-6-luna")];
    expect(currentModelFor("pi", "openai-codex/gpt-5.6-luna", noDefault)).toBeNull();
    expect(currentModelFor("omp", "", noDefault)).toBeNull();
    expect(currentModelFor("pi", "openai-codex/gpt-6-luna", noDefault)).toBe("openai-codex/gpt-6-luna");
  });

  it("keeps the saved model when a cloud provider names no default", () => {
    expect(currentModelFor("openai", "gpt-5-sol", [model("gpt-6-luna")])).toBe("gpt-5-sol");
  });

  it("keeps empty cloud model unset until a model is picked, and matches catalog recommended fallback for stale models", () => {
    const models = [
      model("gpt-6.1-sol", { recommended: true, smallFast: false }),
      model("gpt-5-mini", { recommended: false, smallFast: true }),
    ];
    expect(currentModelFor("openai", "", models)).toBe("");
    expect(currentModelFor("openai", "gpt-4.1-nano", models)).toBe("gpt-6.1-sol");
  });

  it("selectFastDefaultModel prefers recommended && smallFast -> smallFast -> recommended -> first", () => {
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
    expect(selectFastDefaultModel([model("gpt-4o"), model("gpt-5")])?.id).toBe("gpt-4o");
  });

  it("never overrides an explicitly pinned cloud model", () => {
    const models = [
      model("gpt-6-luna", { recommended: true, smallFast: true }),
      model("gpt-6.1-sol", { recommended: false, smallFast: false }),
    ];
    expect(currentModelFor("openai", "gpt-6.1-sol", models)).toBe("gpt-6.1-sol");
  });
});
