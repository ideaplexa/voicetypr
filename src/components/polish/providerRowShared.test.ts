import { describe, expect, it, vi } from "vitest";
import {
  buildProviderRowViewModel,
  type ProviderRowProps,
} from "@/components/polish/providerRowShared";

function props(providerId: string): ProviderRowProps {
  return {
    provider: {
      id: providerId,
      name: providerId,
      status: "production",
      color: "",
      apiKeyUrl: "",
      installHint: "",
      isCustom: false,
    },
    aiSettings: {
      enabled: true,
      provider: providerId,
      model: "",
      hasApiKey: false,
      modelsByProvider: {},
      reasoningByProvider: {},
      fastModeByProvider: {},
    },
    providerApiKeys: {},
    agentCliStatus: {},
    agentCliProbing: {},
    customModelName: "",
    guidedSetupProvider: null,
    setGuidedSetupProvider: vi.fn(),
    isModelsLoading: () => false,
    getModels: () => [],
    fetchModels: vi.fn(),
    getError: () => null,
    getDisplayModels: () => [],
    providerQuery: "",
    showGuidedSetup: false,
    onSelectModel: vi.fn(),
    onRememberModel: vi.fn(),
    onSelectReasoning: vi.fn(),
    onToggleFastMode: vi.fn(),
    onRefreshAgentCli: vi.fn(),
    onSetupApiKey: vi.fn(),
    onRemoveApiKey: vi.fn(),
  };
}

describe("Polish provider defaults", () => {
  it("shows Codex fast mode on and medium reasoning when settings are absent", () => {
    const view = buildProviderRowViewModel(props("codex"));
    expect(view.fastModeEnabled).toBe(true);
    expect(view.reasoning).toBe("medium");
  });

  it("preserves explicit Codex false and low settings", () => {
    const input = props("codex");
    input.aiSettings.fastModeByProvider.codex = false;
    input.aiSettings.reasoningByProvider.codex = "low";
    const view = buildProviderRowViewModel(input);
    expect(view.fastModeEnabled).toBe(false);
    expect(view.reasoning).toBe("low");
  });

  it.each(["claude-code", "pi", "omp", "opencode", "agy"])(
    "keeps %s defaults unchanged",
    (provider) => {
      const view = buildProviderRowViewModel(props(provider));
      expect(view.fastModeEnabled).toBe(false);
      expect(view.reasoning).toBe(provider === "pi" || provider === "omp" ? "off" : "low");
    },
  );
  it("shows a sanitized installed version without changing readiness", () => {
    const input = props("claude-code");
    input.agentCliStatus["claude-code"] = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
      supportsFastMode: true,
      version: "2.6.6",
    };
    const view = buildProviderRowViewModel(input);
    expect(view.statusCopy).toBe("Installed · v2.6.6");
    expect(view.agentCliReady).toBe(true);
  });

  it("marks an outdated CLI not ready and shows the update-required version", () => {
    const input = props("pi");
    input.agentCliStatus.pi = {
      state: "outdated",
      reasoningLevels: ["off", "low"],
      supportsFastMode: false,
      version: "1.0.0",
      updateCommand: "pi update",
      loginCommand: "pi auth login <provider>",
    };
    const view = buildProviderRowViewModel(input);
    expect(view.statusCopy).toBe("Update required · v1.0.0");
    expect(view.agentCliReady).toBe(false);
    expect(view.hasKey).toBe(false);
  });

});
