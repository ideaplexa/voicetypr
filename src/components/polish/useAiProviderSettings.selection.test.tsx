import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { AIProviderModel } from "@/types/providers";
import { useAiProviderSettings } from "./useAiProviderSettings";

const providerModelsMock = vi.hoisted(() => ({
  fetchModels: vi.fn(),
  getModels: vi.fn(),
  isLoading: vi.fn(() => false),
  getError: vi.fn(() => null),
  clearModels: vi.fn(),
}));

vi.mock("@/hooks/useProviderModels", () => ({
  useAllProviderModels: () => providerModelsMock,
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@/utils/keyring", () => ({
  saveApiKey: vi.fn(),
  hasApiKey: vi.fn(async () => false),
  removeApiKey: vi.fn(),
  getApiKey: vi.fn(async () => null),
}));
vi.mock("sonner", () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
    info: vi.fn(),
  },
}));

const noop = async () => {};
const cliDefault: AIProviderModel = {
  id: "",
  name: "Default",
  recommended: true,
  cliDefault: true,
};
const codexModels: AIProviderModel[] = [
  cliDefault,
  { id: "claude-opus-5-5", name: "Opus 5.5", recommended: false },
];
const agyModels: AIProviderModel[] = [
  cliDefault,
  { id: "gemini-3.6-flash-high", name: "Gemini 3.6 Flash (High)", recommended: false },
];

function useSettings() {
  return useAiProviderSettings({
    readinessAiReady: false,
    settingsLoaded: false,
    onPolishEnabled: noop,
    onModelSelected: () => {},
    onEnabledModelSelected: noop,
    onPolishToggled: noop,
    onActiveProviderCleared: noop,
  });
}

describe("useAiProviderSettings provider selection races", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue(undefined);
    providerModelsMock.getModels.mockImplementation((providerId: string) =>
      providerId === "codex" ? codexModels : [],
    );
  });

  it("does not let stale CLI model discovery overwrite a newer provider selection", async () => {
    let resolveAgyModels!: (models: AIProviderModel[]) => void;
    const agyDiscovery = new Promise<AIProviderModel[]>((resolve) => {
      resolveAgyModels = resolve;
    });
    providerModelsMock.fetchModels.mockImplementation((providerId: string) =>
      providerId === "agy" ? agyDiscovery : Promise.resolve(providerModelsMock.getModels(providerId)),
    );
    const { result } = renderHook(() => useSettings());

    let staleSelection!: Promise<void>;
    act(() => {
      staleSelection = result.current.handleSelectModel("agy", "", { autoDefault: true });
    });
    expect(providerModelsMock.fetchModels).toHaveBeenCalledWith("agy");

    await act(async () => {
      await result.current.handleSelectModel("codex", "", { autoDefault: true });
    });
    expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
      enabled: false,
      provider: "codex",
      model: "claude-opus-5-5",
    });

    await act(async () => {
      resolveAgyModels(agyModels);
      await staleSelection;
    });

    const staleWrites = vi.mocked(invoke).mock.calls.filter(
      ([command, args]) =>
        command === "update_ai_settings" &&
        (args as { provider?: string } | undefined)?.provider === "agy",
    );
    expect(staleWrites).toHaveLength(0);
    expect(result.current.aiSettings.provider).toBe("codex");
    expect(result.current.aiSettings.model).toBe("claude-opus-5-5");
  });
});
