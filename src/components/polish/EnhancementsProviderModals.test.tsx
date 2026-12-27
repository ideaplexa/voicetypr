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
    await waitFor(() => expect(mocks.toastSuccess).toHaveBeenCalled());
    expect(mocks.invoke).toHaveBeenCalledTimes(2);
    expect(mocks.invoke).toHaveBeenLastCalledWith("save_custom_ai_provider_config", {
      baseUrl: "http://localhost:11434/v1",
      model: "local-model",
      apiKey: "",
      enabled: false,
    });
    expect(mocks.removeApiKey).not.toHaveBeenCalled();
    expect(mocks.getApiKey).not.toHaveBeenCalled();
    expect(mocks.saveApiKey).not.toHaveBeenCalled();
  });

  it("saves the credential and enabled selection in one command", async () => {
    let state: AISettings = { ...aiSettings, enabled: true, provider: "openai", model: "gpt" };
    const setAISettings = vi.fn((next: AISettings | ((prev: AISettings) => AISettings)) => {
      state = typeof next === "function" ? next(state) : next;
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
    expect(mocks.invoke).toHaveBeenCalledTimes(2);
    expect(mocks.invoke).toHaveBeenLastCalledWith("save_custom_ai_provider_config", {
      baseUrl: "http://localhost:11434/v1",
      model: "local-model",
      apiKey: "test-key",
      enabled: true,
    });
    expect(mocks.saveApiKey).not.toHaveBeenCalled();
    expect(state).toMatchObject({ enabled: true, provider: "custom", model: "local-model" });
  });

  it("keeps the previous selection and modal open when the transaction fails", async () => {
    const setAISettings = vi.fn();
    const setShowOpenAIConfig = vi.fn();
    const setProviderApiKeys = vi.fn();
    renderModals({ setAISettings, setShowOpenAIConfig, setProviderApiKeys });
    fireEvent.click(screen.getByRole("button", { name: "Test" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).not.toBeDisabled());
    mocks.invoke.mockRejectedValueOnce(new Error("Save failed"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(mocks.toastError).toHaveBeenCalled());
    expect(setAISettings).not.toHaveBeenCalled();
    expect(setShowOpenAIConfig).not.toHaveBeenCalled();
    expect(setProviderApiKeys).not.toHaveBeenCalled();
    expect(mocks.invoke).toHaveBeenCalledTimes(2);
  });
});
