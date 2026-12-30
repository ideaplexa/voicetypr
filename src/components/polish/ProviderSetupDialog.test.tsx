import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  ProviderSetupDialog,
  type ProviderSetupDialogProps,
} from "@/components/polish/ProviderSetupDialog";
import {
  AGENT_CLI_TYPICAL_LATENCY,
  SMALL_FAST_DICTATION_HINT,
  formatPolishLatencyChip,
} from "@/components/polish/providerRowShared";
import type { AiPolishModelStats } from "@/types";
import type { AIProviderConfig, AIProviderModel } from "@/types/providers";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => false) }));

const openaiProvider: AIProviderConfig = {
  id: "openai",
  name: "OpenAI",
  status: "production",
  color: "text-green-600",
  apiKeyUrl: "https://platform.openai.com/api-keys",
  installHint: "",
  isCustom: false,
  supports_reasoning: true,
};

const piProvider: AIProviderConfig = {
  id: "pi",
  name: "pi",
  status: "production",
  color: "text-pink-600",
  apiKeyUrl: "",
  installHint: "Install pi",
  isCustom: false,
};

const openaiModels: AIProviderModel[] = [
  {
    id: "gpt-6-luna",
    name: "GPT-6 Luna",
    recommended: true,
    reasoning: true,
    reasoningLevels: ["none", "low", "medium", "high"],
    smallFast: true,
  },
  {
    id: "gpt-5",
    name: "GPT-5",
    recommended: false,
    reasoning: true,
    reasoningLevels: ["low", "medium", "high"],
    smallFast: false,
  },
];

function makeProps(overrides: Partial<ProviderSetupDialogProps> = {}): ProviderSetupDialogProps {
  return {
    open: true,
    onOpenChange: vi.fn(),
    aiSettings: {
      enabled: true,
      provider: "openai",
      model: "gpt-6-luna",
      hasApiKey: true,
      modelsByProvider: { openai: "gpt-6-luna" },
      reasoningByProvider: { openai: "none" },
      fastModeByProvider: {},
    },
    providers: [openaiProvider, piProvider],
    providerApiKeys: { openai: true, pi: true },
    agentCliStatus: {
      pi: { state: "ready", reasoningLevels: ["off", "low"], supportsFastMode: false },
    },
    agentCliProbing: {},
    customModelName: "",
    guidedSetupProvider: null,
    setGuidedSetupProvider: vi.fn(),
    isModelsLoading: () => false,
    getModels: (id) => (id === "openai" ? openaiModels : []),
    fetchModels: vi.fn(),
    getError: () => null,
    getDisplayModels: (id) => (id === "openai" ? openaiModels : []),
    showGuidedSetup: false,
    showAiModelReselectionNotice: false,
    providerTab: "cloud",
    setProviderTab: vi.fn(),
    providerSearch: "",
    setProviderSearch: vi.fn(),
    onSelectModel: vi.fn(async () => {}),
    onRememberModel: vi.fn(async () => {}),
    onSelectReasoning: vi.fn(async () => {}),
    onToggleFastMode: vi.fn(async () => {}),
    onRefreshAgentCli: vi.fn(async () => {}),
    onSetupApiKey: vi.fn(async () => {}),
    onRemoveApiKey: vi.fn(async () => {}),
    ...overrides,
  };
}

describe("formatPolishLatencyChip", () => {
  it("formats singular, plural, and empty stats", () => {
    expect(formatPolishLatencyChip(undefined)).toBe("not used yet");
    expect(
      formatPolishLatencyChip({
        provider: "openai",
        model: "gpt-6-luna",
        avg_ms: 0,
        runs: 0,
        last_used_ms: 0,
      }),
    ).toBe("not used yet");
    expect(
      formatPolishLatencyChip({
        provider: "pi",
        model: "",
        avg_ms: 6420,
        runs: 1,
        last_used_ms: 1,
      }),
    ).toBe("≈6.4s · your last 1 run");
    expect(
      formatPolishLatencyChip({
        provider: "openai",
        model: "gpt-6-luna",
        avg_ms: 810,
        runs: 5,
        last_used_ms: 2,
      }),
    ).toBe("≈0.8s · your last 5 runs");
  });
});

describe("ProviderSetupDialog speed guidance and latency chips", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("shows small-fast hint on cloud models without filtering and displays measured latency", async () => {
    const stats: AiPolishModelStats[] = [
      {
        provider: "openai",
        model: "gpt-6-luna",
        avg_ms: 800,
        runs: 5,
        last_used_ms: 100,
      },
    ];
    vi.mocked(invoke).mockResolvedValue(stats);
    const user = userEvent.setup();

    render(<ProviderSetupDialog {...makeProps()} />);

    expect(await screen.findByText("≈0.8s · your last 5 runs")).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("get_ai_polish_stats");

    await user.click(screen.getByRole("combobox", { name: "Model for OpenAI" }));
    expect(await screen.findByText(SMALL_FAST_DICTATION_HINT)).toBeInTheDocument();
    expect(screen.getByText(/GPT-5/)).toBeInTheDocument();
  });

  it("shows honest ~5s typical copy and latency chip on CLI rows", async () => {
    vi.mocked(invoke).mockResolvedValue([
      {
        provider: "pi",
        model: "",
        avg_ms: 6400,
        runs: 1,
        last_used_ms: 100,
      },
    ]);

    render(<ProviderSetupDialog {...makeProps({ providerTab: "local" })} />);

    expect(await screen.findByText("Installed")).toBeInTheDocument();
    expect(screen.getByText(AGENT_CLI_TYPICAL_LATENCY)).toBeInTheDocument();
    expect(await screen.findByText("≈6.4s · your last 1 run")).toBeInTheDocument();
  });

  it("shows outdated CLI guidance, disables controls, and copies the update command", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    render(
      <ProviderSetupDialog
        {...makeProps({
          providerTab: "local",
          agentCliStatus: {
            pi: {
              state: "outdated",
              reasoningLevels: ["off", "low"],
              supportsFastMode: false,
              version: "1.0.0",
              updateCommand: "pi update",
              loginCommand: "pi auth login <provider>",
            },
          },
        })}
      />,
    );

    expect(await screen.findByText("Update required · v1.0.0")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Model for pi" })).toBeDisabled();
    expect(screen.getByRole("combobox", { name: "Thinking for pi" })).toBeDisabled();
    expect(screen.getByText("pi update")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Copy pi update command" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("pi update"));
    expect(await screen.findByText("Copied")).toBeInTheDocument();
  });

  it("keeps an explicit CLI default explicit when its provider row is reselected", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    const onSelectModel = vi.fn(async () => {});
    const cliModels: AIProviderModel[] = [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      { id: "openai/gpt-6.1-sol", name: "GPT-6.1 Sol", recommended: false },
    ];
    const base = makeProps();
    render(
      <ProviderSetupDialog
        {...makeProps({
          providerTab: "local",
          aiSettings: {
            ...base.aiSettings,
            modelsByProvider: { pi: "" },
          },
          getModels: (id) => (id === "pi" ? cliModels : []),
          getDisplayModels: (id) => (id === "pi" ? cliModels : []),
          onSelectModel,
        })}
      />,
    );

    fireEvent.keyDown(await screen.findByRole("button", { name: "Select pi" }), { key: "Enter" });

    expect(onSelectModel).toHaveBeenCalledWith("pi", "", { autoDefault: false });
  });

  it("lets a mouse click select a ready agent row inside the dialog", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    const onSelectModel = vi.fn(async () => {});
    render(
      <ProviderSetupDialog
        {...makeProps({ providerTab: "local", onSelectModel })}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Select pi" }));

    expect(onSelectModel).toHaveBeenCalledWith("pi", "", { autoDefault: true });
  });

  it("opens the provider key page through the Tauri opener", async () => {
    vi.mocked(invoke).mockResolvedValue([]);
    render(
      <ProviderSetupDialog
        {...makeProps({ providerApiKeys: { openai: false, pi: true } })}
      />,
    );

    fireEvent.click(await screen.findByRole("button", { name: /Get key/i }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("plugin:opener|open_url", {
        url: "https://platform.openai.com/api-keys",
        with: null,
      }),
    );
  });

  it("fails soft to 'not used yet' when get_ai_polish_stats rejects", async () => {
    vi.mocked(invoke).mockRejectedValue(new Error("store unavailable"));

    render(<ProviderSetupDialog {...makeProps()} />);

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_ai_polish_stats"));
    expect(await screen.findByText("not used yet")).toBeInTheDocument();
  });

  it("does not alias CLI default stats when needsLatestModel is true and hides 'not used yet' on uninstalled CLIs", async () => {
    vi.mocked(invoke).mockResolvedValue([
      {
        provider: "pi",
        model: "",
        avg_ms: 6400,
        runs: 2,
        last_used_ms: 100,
      },
    ]);

    const { rerender } = render(
      <ProviderSetupDialog
        {...makeProps({
          providerTab: "local",
          getDisplayModels: (id) =>
            id === "pi" ? [{ id: "openai/gpt-6-luna", name: "GPT-6 Luna", recommended: true }] : [],
        })}
      />,
    );

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_ai_polish_stats"));
    expect(screen.queryByText(/≈6\.4s/)).not.toBeInTheDocument();
    expect(screen.getByText("not used yet")).toBeInTheDocument();

    rerender(
      <ProviderSetupDialog
        {...makeProps({
          providerTab: "local",
          agentCliStatus: {
            pi: {
              state: "missing",
              reasoningLevels: [],
              supportsFastMode: false,
            },
          },
          getDisplayModels: () => [],
        })}
      />,
    );
    expect(screen.getByText("Not found on this computer")).toBeInTheDocument();
    expect(screen.getByText(AGENT_CLI_TYPICAL_LATENCY)).toBeInTheDocument();
    expect(screen.queryByText("not used yet")).not.toBeInTheDocument();
  });
});
