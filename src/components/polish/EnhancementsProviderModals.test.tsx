import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AISettings } from "@/types/ai";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  getApiKey: vi.fn(),
  saveApiKey: vi.fn(),
  removeApiKey: vi.fn(),
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));

vi.mock("@/utils/keyring", () => ({
  getApiKey: (...args: unknown[]) => mocks.getApiKey(...args),
  saveApiKey: (...args: unknown[]) => mocks.saveApiKey(...args),
  removeApiKey: (...args: unknown[]) => mocks.removeApiKey(...args),
}));

vi.mock("sonner", () => ({
  toast: {
    success: mocks.toastSuccess,
    error: mocks.toastError,
  },
}));

import { EnhancementsProviderModals } from "./EnhancementsProviderModals";

const aiSettings: AISettings = {
  enabled: false,
  provider: "",
  model: "",
  hasApiKey: false,
  modelsByProvider: {},
  reasoningByProvider: {},
  fastModeByProvider: {},
};

function renderModals(props: Partial<Parameters<typeof EnhancementsProviderModals>[0]> = {}) {
  return render(
    <EnhancementsProviderModals
      showApiKeyModal={false}
      setShowApiKeyModal={vi.fn()}
      setGuidedSetupProvider={vi.fn()}
      handleApiKeySubmit={vi.fn(async () => {})}
      selectedProvider="openai"
      isLoading={false}
      setIsLoading={vi.fn()}
      showOpenAIConfig={true}
      setShowOpenAIConfig={vi.fn()}
      openAIDefaultBaseUrl="https://api.openai.com/v1"
      setOpenAIDefaultBaseUrl={vi.fn()}
      customModelName="previous-model"
      setCustomModelName={vi.fn()}
      aiSettings={aiSettings}
      setAISettings={vi.fn()}
      setProviderApiKeys={vi.fn()}
      {...props}
    />,
  );
}

describe("EnhancementsProviderModals custom provider save", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.invoke.mockResolvedValue(undefined);
    mocks.getApiKey.mockResolvedValue("old-endpoint-secret");
    mocks.saveApiKey.mockResolvedValue(undefined);
    mocks.removeApiKey.mockResolvedValue(undefined);
  });

  it("saves a blank reconfigured key exactly as the no-auth endpoint was tested", async () => {
    renderModals();

    fireEvent.change(screen.getByLabelText("API Base URL"), {
      target: { value: "http://localhost:11434/v1" },
    });
    fireEvent.change(screen.getByLabelText("Model ID"), {
      target: { value: "local-model" },
    });

    fireEvent.click(screen.getByRole("button", { name: "Test" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled());
    expect(mocks.invoke).toHaveBeenCalledWith("test_openai_endpoint", {
      baseUrl: "http://localhost:11434/v1",
      model: "local-model",
      apiKey: undefined,
      noAuth: true,
    });

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(mocks.removeApiKey).toHaveBeenCalledWith("custom"));

    expect(mocks.invoke).toHaveBeenCalledWith("validate_ai_api_key", {
      args: {
        provider: "custom",
        apiKey: "",
        baseUrl: "http://localhost:11434/v1",
        model: "local-model",
        noAuth: true,
      },
    });
    expect(mocks.invoke).toHaveBeenCalledWith("set_openai_config", {
      args: { baseUrl: "http://localhost:11434/v1", noAuth: true },
    });
    expect(mocks.getApiKey).not.toHaveBeenCalled();
    expect(mocks.saveApiKey).not.toHaveBeenCalled();
    expect(
      mocks.invoke.mock.calls.some(
        ([command, payload]) =>
          command === "cache_ai_api_key" ||
          (JSON.stringify(payload) ?? "").includes("old-endpoint-secret"),
      ),
    ).toBe(false);
  });

  it("keeps Polish enabled when 'api-key-saved' turns it off mid-save", async () => {
    let state: AISettings = { ...aiSettings, enabled: true, provider: "openai", model: "gpt" };
    const setAISettings = vi.fn((next: AISettings | ((prev: AISettings) => AISettings)) => {
      state = typeof next === "function" ? next(state) : next;
    });
    mocks.saveApiKey.mockImplementation(async () => {
      state = { ...state, provider: "custom", enabled: false };
    });
    renderModals({ aiSettings: state, setAISettings });

    fireEvent.change(screen.getByLabelText("API Base URL"), {
      target: { value: "http://localhost:11434/v1" },
    });
    fireEvent.change(screen.getByLabelText("Model ID"), { target: { value: "local-model" } });
    fireEvent.change(screen.getByLabelText(/API Key/), { target: { value: "test-key" } });
    fireEvent.click(screen.getByRole("button", { name: "Test" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(setAISettings).toHaveBeenCalled());
    expect(state).toMatchObject({ enabled: true, provider: "custom", model: "local-model" });
  });
});
