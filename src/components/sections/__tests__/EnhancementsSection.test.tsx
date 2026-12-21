import { render, screen, fireEvent, waitFor, within, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, it, expect, vi, beforeEach } from "vitest";
import { EnhancementsSection } from "../EnhancementsSection";
import { DictionarySection } from "../DictionarySection";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { useEnhancementsStore } from "@/state/enhancements";
import { useWritingSettings } from "@/state/writingSettings";
import { SettingsProvider } from "@/contexts/SettingsContext";
import { hasApiKey, saveApiKey } from "@/utils/keyring";
import { defaultWritingSettings, mergeWritingSettings } from "@/types/writing";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

type MockEventHandler = (event: { payload: unknown }) => void | Promise<void>;
const eventListeners = vi.hoisted(() => new Map<string, MockEventHandler>());

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (event: string, handler: MockEventHandler) => {
    eventListeners.set(event, handler);
    return () => {
      if (eventListeners.get(event) === handler) {
        eventListeners.delete(event);
      }
    };
  }),
}));

const readinessState = vi.hoisted(() => ({
  value: null as { ai_ready: boolean } | null,
}));

vi.mock("@/contexts/ReadinessContext", () => ({
  useReadinessState: () => readinessState.value,
}));

const licenseState = vi.hoisted(() => ({
  value: { status: "trial" } as { status: "licensed" | "trial" | "expired" | "none" } | null,
}));

vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => ({ status: licenseState.value }),
}));

vi.mock("sonner", () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
    info: vi.fn(),
  },
}));

vi.mock("@/utils/keyring", () => ({
  saveApiKey: vi.fn().mockResolvedValue(undefined),
  hasApiKey: vi.fn().mockResolvedValue(false),
  removeApiKey: vi.fn().mockResolvedValue(undefined),
  getApiKey: vi.fn().mockResolvedValue(null),
}));

const providerModels = vi.hoisted(
  (): Record<
    string,
    Array<{
      id: string;
      name: string;
      recommended: boolean;
      reasoning?: boolean;
      reasoningLevels?: string[];
      supportsFastMode?: boolean;
      contextWindow?: number | null;
      sourceProvider?: string | null;
      cliDefault?: boolean;
      costInput?: number | null;
      costOutput?: number | null;
    }>
  > => ({
    gemini: [
      {
        id: "gemini-3.8-flash",
        name: "Gemini 3.8 Flash",
        recommended: true,
        reasoningLevels: ["low", "medium", "high"],
      },
      {
        id: "gemini-3.5-flash-lite",
        name: "Gemini 3.5 Flash Lite",
        recommended: false,
      },
    ],
    openai: [
      {
        id: "gpt-6.1-sol",
        name: "GPT-6.1 Sol",
        recommended: true,
        reasoning: true,
        reasoningLevels: ["minimal", "low", "medium", "high"],
        supportsFastMode: true,
        contextWindow: 1050000,
        costInput: 2,
        costOutput: 10,
      },
      { id: "gpt-6-luna", name: "GPT-6 Luna", recommended: false },
    ],
    anthropic: [{ id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", recommended: true, reasoning: true, reasoningLevels: ["low", "medium", "high"] }],
    groq: [
      {
        id: "llama-3.3-70b-versatile",
        name: "Llama 3.3 70B Versatile",
        recommended: true,
      },
    ],
    "claude-code": [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      { id: "fable", name: "Fable 5.1", recommended: false },
      { id: "sonnet", name: "Sonnet 5.5", recommended: false },
      { id: "opus", name: "Opus 5.5", recommended: false },
    ],
    pi: [
      {
        id: "",
        name: "Default",
        recommended: true,
        cliDefault: true,
      },
      {
        id: "openai/gpt-6.1-sol",
        name: "GPT-6.1 Sol",
        recommended: false,
        sourceProvider: "OpenAI",
      },
      {
        id: "anthropic/claude-sonnet-5-5",
        name: "Claude Sonnet 5.5",
        recommended: false,
        sourceProvider: "Anthropic",
      },
    ],
    omp: [
      {
        id: "",
        name: "Default",
        recommended: true,
        cliDefault: true,
      },
      {
        id: "google/gemini-3.8-flash",
        name: "Gemini 3.8 Flash",
        recommended: false,
        sourceProvider: "Google",
      },
    ],
    codex: [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      {
        id: "claude-opus-5-5",
        name: "Opus 5.5",
        recommended: false,
        reasoning: true,
      },
      {
        id: "gpt-6.1-sol",
        name: "GPT-6.1 Sol",
        recommended: false,
        reasoning: true,
      },
    ],
    fx: [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      {
        id: "openai/gpt-5.3-codex",
        name: "GPT-5.3 Codex",
        recommended: false,
        reasoning: true,
      },
    ],
    agy: [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      { id: "gemini-3.6-flash-high", name: "Gemini 3.6 Flash (High)", recommended: false, reasoning: true },
    ],
  }),
);
const modelDiscovery = vi.hoisted(() => ({
  loading: {} as Record<string, boolean>,
  errors: {} as Record<string, string | null>,
  hiddenProviders: new Set<string>(),
  fetchModels: vi.fn((providerId: string, _signal?: AbortSignal, _options?: { force?: boolean }) =>
    Promise.resolve(providerModels[providerId] || []),
  ),
}));

vi.mock("@/hooks/useProviderModels", () => ({
  useAllProviderModels: () => ({
    fetchModels: (...args: [string, AbortSignal?, { force?: boolean }?]) =>
      modelDiscovery.fetchModels(...args),
    getModels: (providerId: string) =>
      modelDiscovery.hiddenProviders.has(providerId) ? [] : providerModels[providerId] || [],
    isLoading: (providerId: string) => modelDiscovery.loading[providerId] || false,
    getError: (providerId: string) => modelDiscovery.errors[providerId] || null,
    clearModels: (providerId: string) => {
      delete modelDiscovery.errors[providerId];
      delete modelDiscovery.loading[providerId];
    },
  }),
}));

const baseAISettings = {
  enabled: false,
  provider: "",
  model: "",
  hasApiKey: false,
  modelsByProvider: {},
  reasoningByProvider: {},
  fastModeByProvider: {},
  aiModelNeedsReselection: false,
};
let aiSettingsResponse: typeof baseAISettings = baseAISettings;
let aiSettingsHandler: (() => Promise<typeof aiSettingsResponse>) | undefined;

const enabledAISettings = {
  enabled: true,
  provider: "openai",
  model: "gpt-6.1-sol",
  hasApiKey: true,
  modelsByProvider: {
    openai: "gpt-6.1-sol",
  },
  reasoningByProvider: {},
  fastModeByProvider: {},
  aiModelNeedsReselection: false,
};

const providerListResponse = [
  {
    id: "openai",
    name: "OpenAI",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "gemini",
    name: "Google Gemini",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "anthropic",
    name: "Anthropic",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "custom",
    name: "Custom (OpenAI-compatible)",
    status: "production",
    supportsBaseUrl: true,
  },
  {
    id: "groq",
    name: "Groq",
    status: "experimental",
    supportsReasoning: false,
  },
  {
    id: "claude-code",
    name: "Claude Code",
    status: "production",
    supportsReasoning: false,
  },
  { id: "pi", name: "pi", status: "production", supportsReasoning: false },
  {
    id: "omp",
    name: "oh-my-pi",
    status: "production",
    supportsReasoning: false,
  },
  {
    id: "codex",
    name: "Codex",
    status: "production",
    supportsReasoning: false,
  },
  {
    id: "opencode",
    name: "OpenCode",
    status: "production",
    supportsReasoning: false,
  },
  { id: "fx", name: "fx", status: "production", supportsReasoning: false },
  { id: "agy", name: "Antigravity", status: "production", supportsReasoning: false },
];
const localAgentProviderIds = new Set([
  "claude-code",
  "pi",
  "omp",
  "codex",
  "opencode",
  "fx", "agy",
]);

const isAgentCliProviderForTest = (providerId: string) => localAgentProviderIds.has(providerId);

let rejectWritingSettingsUpdate = false;
let agentCliProbeResponse: {
  state: "ready" | "missing" | "unsafe_launcher";
  reasoningLevels?: string[];
  supportsFastMode?: boolean;
} = { state: "missing" };
let agentCliProbeHandler:
  | ((args?: Record<string, unknown>) => Promise<typeof agentCliProbeResponse>)
  | undefined;
let enhancementOptionsResponse = { preset: "PersonalDictation" };

const baseAppSettings = {
  hotkey: "CommandOrControl+Shift+Space",
  current_model: "base",
  current_model_engine: "whisper",
  speech_language: "en",
  transcription_task: "transcribe",
  final_text_language: "same_as_transcript",
  theme: "system",
};

function renderWithProviders() {
  return render(
    <SettingsProvider>
      <EnhancementsSection />
    </SettingsProvider>,
  );
}

async function openPolishTab(
  user: ReturnType<typeof userEvent.setup>,
  name: "Provider" | "Dictionary" | "Corrections" | "Snippets" | "Modes",
) {
  if (name === "Dictionary" || name === "Corrections" || name === "Snippets") {
    if (!screen.queryByRole("heading", { name: "Dictionary" })) render(<DictionarySection />);
    if (name !== "Dictionary") {
      await user.click(screen.getByRole("tab", { name: new RegExp(`^${name} \\d+$`) }));
    }
  }
  await screen.findByRole("region", { name });
}

async function openModes(user: ReturnType<typeof userEvent.setup>) {
  await openPolishTab(user, "Modes");
}

async function addCorrection(user: ReturnType<typeof userEvent.setup>, from: string) {
  await user.click(await screen.findByRole("button", { name: /add rule/i }));
  fireEvent.change(screen.getByLabelText("Match"), { target: { value: from } });
  fireEvent.change(screen.getByLabelText("Replace"), { target: { value: "replacement" } });
  await user.click(screen.getByRole("button", { name: "Save" }));
}

async function getProviderSetupPanel() {
  const launcher = await screen.findByRole("button", {
    name: "Choose provider and model",
  });
  const alreadyOpen =
    screen.queryByRole("dialog", { name: /Choose provider & model/i }) ??
    screen.queryByRole("dialog");
  if (!alreadyOpen) {
    await waitFor(() => expect(launcher).toBeEnabled());
    fireEvent.click(launcher);
  }
  return await screen.findByRole("dialog");
}

describe("EnhancementsSection", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    eventListeners.clear();
    useEnhancementsStore.getState().clearPolishError();
    useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
    readinessState.value = null;
    licenseState.value = { status: "trial" };
    modelDiscovery.loading = {};
    modelDiscovery.errors = {};
    modelDiscovery.hiddenProviders.clear();
    window.localStorage.clear();
    rejectWritingSettingsUpdate = false;
    agentCliProbeHandler = undefined;
    aiSettingsHandler = undefined;
    aiSettingsResponse = baseAISettings;
    enhancementOptionsResponse = { preset: "PersonalDictation" };
    agentCliProbeResponse = {
      state: "missing",
    };
    (hasApiKey as ReturnType<typeof vi.fn>).mockResolvedValue(false);
    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_settings") {
          return Promise.resolve(baseAppSettings);
        }
        if (cmd === "save_settings") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_local_light_status") {
          return Promise.resolve({
            supported: true,
            platform: "macos",
            enabled: false,
            published: false,
            state: { state: "unavailable" },
            download_size: 580_000_000,
            model_size: 562_016_192,
            installed_size: 0,
          });
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve(enhancementOptionsResponse);
        }
        if (cmd === "update_enhancement_options") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_spoken_punctuation_commands") {
          return Promise.resolve([{ code: "en", prefix: "punctuation", escape: "literal", commands: [
            { phrases: ["comma"], symbol: ",", trigger: "always" },
          ] }]);
        }
        if (cmd === "get_writing_settings") {
          return Promise.resolve(defaultWritingSettings);
        }
        if (cmd === "update_writing_settings") {
          return rejectWritingSettingsUpdate
            ? Promise.reject(new Error("disk full"))
            : Promise.resolve(undefined);
        }
        if (cmd === "get_ai_settings") {
          return aiSettingsHandler ? aiSettingsHandler() : Promise.resolve(aiSettingsResponse);
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          const model =
            (aiSettingsResponse.modelsByProvider as Record<string, string>)[provider] ??
            (aiSettingsResponse.provider === provider ? aiSettingsResponse.model : "");
          return Promise.resolve({ ...aiSettingsResponse, provider, model });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        if (cmd === "update_ai_settings") {
          const nextAISettings = args as typeof aiSettingsResponse;
          aiSettingsResponse = {
            ...aiSettingsResponse,
            ...nextAISettings,
            aiModelNeedsReselection: nextAISettings.model
              ? false
              : aiSettingsResponse.aiModelNeedsReselection,
          };

          return Promise.resolve(undefined);
        }
        if (cmd === "cache_ai_api_key") {
          return Promise.resolve(undefined);
        }
        if (cmd === "probe_agent_cli") {
          return agentCliProbeHandler
            ? agentCliProbeHandler(args)
            : Promise.resolve(agentCliProbeResponse);
        }
        return Promise.resolve(undefined);
      },
    );
  });

  // Tests that simulate an external CLI account change swap the shared
  // provider catalog; restore it (and the default fetch implementation)
  // so later tests keep seeing the pristine fixtures.
  let claudeCodeModelsRestore: (() => void) | undefined;
  afterEach(() => {
    claudeCodeModelsRestore?.();
    claudeCodeModelsRestore = undefined;
    modelDiscovery.fetchModels.mockImplementation((providerId: string) =>
      Promise.resolve(providerModels[providerId] || []),
    );
  });

  describe("Legacy Polish settings", () => {
    const withSettings = (overrides: Record<string, unknown>) => {
      const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
        | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
        | undefined;
      (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
        cmd === "get_settings"
          ? Promise.resolve({ ...baseAppSettings, ...overrides })
          : original?.(cmd, args),
      );
    };

    it("keeps a legacy saved setting out of the setup UI without resetting it", async () => {
      withSettings({ builtin_polish_enabled: true, final_text_language: "de" });
      enhancementOptionsResponse = { preset: "CleanDictation" };
      renderWithProviders();

      expect(await screen.findByText("Connect and enable an AI provider to translate the final text.")).toBeInTheDocument();
      expect(screen.getByRole("switch", { name: "Enable AI Polish" })).not.toBeChecked();
      expect(screen.getByText("Polish is off")).toBeInTheDocument();
      expect(invoke).not.toHaveBeenCalledWith(
        "save_settings",
        expect.objectContaining({ settings: expect.objectContaining({ builtin_polish_enabled: false }) }),
      );
    });


  });

  it("renders cloud providers in the provider setup tabs", async () => {
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    expect(within(providersPanel).getByRole("tab", { name: "Cloud API" })).toHaveAttribute(
      "data-active",
    );
    expect(within(providersPanel).getByRole("tab", { name: "Local Agents" })).toBeInTheDocument();
    expect(within(providersPanel).getByRole("heading", { name: "OpenAI" })).toBeInTheDocument();
    expect(
      within(providersPanel).getByRole("heading", { name: "Google Gemini" }),
    ).toBeInTheDocument();
    expect(within(providersPanel).getByRole("heading", { name: "Anthropic" })).toBeInTheDocument();
    expect(within(providersPanel).getByText("Experimental")).toBeInTheDocument();
    expect(
      within(providersPanel).getByLabelText("Search cloud providers and models"),
    ).toBeInTheDocument();
  });

  it("does not restart local-agent probes on rerender or ai-ready events", async () => {
    const user = userEvent.setup();
    const view = renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    await waitFor(() => {
      const probeCalls = vi
        .mocked(invoke)
        .mock.calls.filter(([command]) => command === "probe_agent_cli");
      expect(probeCalls).toHaveLength(7);
      expect(eventListeners.has("ai-ready")).toBe(true);
    });

    readinessState.value = { ai_ready: false };
    view.rerender(
      <SettingsProvider>
        <EnhancementsSection />
      </SettingsProvider>,
    );
    await eventListeners.get("ai-ready")?.({ payload: null });

    await waitFor(() => {
      const probeCalls = vi
        .mocked(invoke)
        .mock.calls.filter(([command]) => command === "probe_agent_cli");
      expect(probeCalls).toHaveLength(7);
    });
  });

  it("filters cloud providers and exposes matching models in the model select", async () => {
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai" || providerId === "groq",
    );
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.type(
      within(providersPanel).getByLabelText("Search cloud providers and models"),
      "llama",
    );

    await waitFor(() => {
      expect(
        within(providersPanel).queryByRole("heading", { name: "OpenAI" }),
      ).not.toBeInTheDocument();
      expect(within(providersPanel).getByRole("heading", { name: "Groq" })).toBeInTheDocument();
    });
    await user.click(within(providersPanel).getByRole("combobox", { name: "Model for Groq" }));
    expect(
      await screen.findByRole("option", { name: /llama 3\.3 70b versatile/i }),
    ).toBeInTheDocument();
  });

  it("persists a model selected from the compact model dropdown", async () => {
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(
      within(providersPanel).getByRole("combobox", {
        name: "Model for OpenAI",
      }),
    );
    await user.click(await screen.findByRole("option", { name: /gpt-6 luna/i }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: false,
        provider: "openai",
        model: "gpt-6-luna",
      });
    });
  });

  it("organizes Polish controls into task-led sections", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    expect(await screen.findByRole("region", { name: "Provider" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Choose provider and model" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Dictionary" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Corrections" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Snippets" })).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Modes" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Style" })).not.toBeInTheDocument();

    await openModes(user);
    expect(await screen.findByText("Default style")).toBeInTheDocument();
    expect(screen.getByText("Per-app styles")).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("list_ai_providers");
  });

  it("keeps the default mode picker segmented control in Modes", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    await openModes(user);
    expect(await screen.findByRole("group", { name: "Default style" })).toBeInTheDocument();
    for (const mode of ["Off", "Clean", "Writing", "Notes", "Message", "Code"]) {
      expect(screen.getByRole("button", { name: mode })).toBeInTheDocument();
    }
    expect(screen.queryByRole("region", { name: "Style" })).not.toBeInTheDocument();
  });

  it("changes the default style and its illustrative result", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: true };
    vi.mocked(hasApiKey).mockImplementation(async (providerId: string) => providerId === "openai");
    const user = userEvent.setup();
    renderWithProviders();
    await waitFor(() => expect(screen.getByRole("button", { name: "Writing" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Writing" }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_enhancement_options", { options: { preset: "Writing" } });
      expect(screen.getByText("Let's meet on Wednesday to review the draft.")).toBeInTheDocument();
    });
    expect(screen.getByText("Results vary by provider and model.")).toBeInTheDocument();
    expect(screen.getByText("You said")).toBeInTheDocument();
    expect(screen.getByText("Style example")).toBeInTheDocument();
  });

  it("puts AI Polish first, with one setup entry, followed by style, behavior and offline tools", async () => {
    renderWithProviders();

    const provider = screen.getByRole("region", { name: "Provider" });
    const polishSwitch = within(provider).getByRole("switch", { name: "Enable AI Polish" });
    await waitFor(() => expect(polishSwitch).toBeEnabled());
    expect(screen.getAllByRole("heading").map((heading) => heading.textContent)).toEqual([
      "Polish", "AI Polish", "Default style", "Polish behavior", "Per-app styles", "Offline dictation tools", "Local Light",
    ]);
    const behavior = screen.getByRole("heading", { name: "Polish behavior" }).closest("section")!;
    expect(within(behavior).getAllByRole("switch")).toEqual(
      ["Keep my words", "Learn tone per app", "Use nearby text", "Note for AI apps"].map((name) => within(behavior).getByRole("switch", { name })),
    );
    expect(within(behavior).getByText("Final text language")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Choose provider and model" })).toHaveLength(1);

    await userEvent.setup().click(polishSwitch);
    expect(await screen.findByRole("tab", { name: "Cloud API" })).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());
  });

  it("enables only Clean for a verified Local Light install when no provider is selected", async () => {
    const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
      | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
      | undefined;
    (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      cmd === "get_local_light_status"
        ? Promise.resolve({
            supported: true,
            platform: "macos",
            enabled: true,
            published: true,
            state: { state: "ready" },
            download_size: 580_000_000,
            model_size: 562_016_192,
            installed_size: 580_000_000,
          })
        : original?.(cmd, args),
    );
    renderWithProviders();

    expect(await screen.findByText("Verified files are stored on this device.")).toBeInTheDocument();
    const styles = screen.getByRole("group", { name: "Default style" });
    await waitFor(() => expect(within(styles).getByRole("button", { name: "Clean" })).toBeEnabled());
    expect(within(styles).getByRole("button", { name: "Writing" })).toBeDisabled();
    expect(within(styles).getByRole("button", { name: "Notes" })).toBeDisabled();
  });

  it("treats a keyless custom provider as the selected provider instead of Local Light", async () => {
    aiSettingsResponse = {
      ...baseAISettings,
      enabled: true,
      provider: "custom",
      model: "local-model",
      modelsByProvider: { custom: "local-model" },
    };
    const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
      | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
      | undefined;
    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) =>
        cmd === "get_local_light_status"
          ? Promise.resolve({
              supported: true,
              platform: "macos",
              enabled: true,
              published: true,
              state: { state: "ready" },
              download_size: 580_000_000,
              model_size: 562_016_192,
              installed_size: 580_000_000,
            })
          : original?.(cmd, args),
    );
    renderWithProviders();

    expect(await screen.findByText("Verified files are stored on this device.")).toBeInTheDocument();
    const styles = screen.getByRole("group", { name: "Default style" });
    await waitFor(() =>
      expect(within(styles).getByRole("button", { name: "Writing" })).toBeEnabled(),
    );
    expect(within(styles).getByRole("button", { name: "Notes" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Choose provider and model" })).toHaveTextContent(
      "Custom",
    );
  });

  it("does not treat Local Light as available when a local agent is selected", async () => {
    aiSettingsResponse = {
      ...baseAISettings,
      provider: "claude-code",
      modelsByProvider: { "claude-code": "" },
    };
    agentCliProbeResponse = { state: "missing" };
    const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
      | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
      | undefined;
    (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      cmd === "get_local_light_status"
        ? Promise.resolve({
            supported: true,
            platform: "macos",
            enabled: true,
            published: true,
            state: { state: "ready" },
            download_size: 580_000_000,
            model_size: 562_016_192,
            installed_size: 580_000_000,
          })
        : original?.(cmd, args),
    );
    renderWithProviders();

    expect(await screen.findByText("Verified files are stored on this device.")).toBeInTheDocument();
    const styles = screen.getByRole("group", { name: "Default style" });
    await waitFor(() => expect(screen.getByRole("button", { name: "Choose provider and model" })).toHaveTextContent("Claude Code"));
    expect(within(styles).getByRole("button", { name: "Clean" })).toBeDisabled();
  });

  it("keeps both offline command references collapsed and saves their switches independently", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    const offline = within(screen.getByRole("region", { name: "Offline dictation tools" }));
    const punctuation = offline.getByRole("switch", { name: "Spoken punctuation" });
    const commands = offline.getByRole("switch", { name: "Voice commands" });
    await waitFor(() => expect(commands).not.toHaveAttribute("aria-disabled", "true"));
    expect(offline.queryByRole("table")).not.toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("get_spoken_punctuation_commands");

    const voiceReference = offline.getByRole("button", { name: "Show voice commands" });
    await user.click(voiceReference);
    expect(within(offline.getByRole("table")).getByText("delete that")).toBeInTheDocument();
    await user.click(voiceReference);
    expect(offline.queryByRole("table")).not.toBeInTheDocument();

    const punctuationReference = offline.getByRole("button", { name: "Show commands" });
    await user.click(punctuationReference);
    expect(await offline.findByRole("cell", { name: "comma" })).toBeInTheDocument();
    await user.click(punctuationReference);
    expect(offline.queryByRole("table")).not.toBeInTheDocument();

    await user.click(punctuation);
    await waitFor(() => expect(punctuation).toBeChecked());
    await user.click(commands);
    await waitFor(() => expect(commands).toBeChecked());
    expect(useWritingSettings.getState().settings).toMatchObject({
      spoken_punctuation: true,
      editing_commands: true,
    });
  });

  it("shows cloud and local setup tabs when Polish is unconfigured", async () => {
    renderWithProviders();
    expect(
      await screen.findByRole("button", {
        name: "Choose provider and model",
      }),
    ).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Enable AI Polish" })).toBeInTheDocument();

    const providersPanel = await getProviderSetupPanel();
    expect(
      within(providersPanel).getByText(
        "Use your own cloud API key or an agent already installed on this Mac.",
      ),
    ).toBeInTheDocument();
    expect(within(providersPanel).getByRole("tab", { name: "Cloud API" })).toBeInTheDocument();
    expect(within(providersPanel).getByRole("tab", { name: "Local Agents" })).toBeInTheDocument();
    expect(
      within(providersPanel).getByRole("heading", {
        name: "Choose provider & model",
      }),
    ).toBeInTheDocument();
  });

  it("keeps the selected provider and model in the launcher summary", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();

    const launcher = await screen.findByRole("button", {
      name: "Choose provider and model",
    });
    // The summary text arrives after the async settings load — wait for it
    // instead of asserting once (this raced under full-suite load).
    await waitFor(() => expect(launcher).toHaveTextContent("OpenAI · GPT-6.1 Sol"), {
      timeout: 3000,
    });
    expect(launcher).toHaveTextContent("Change");
    expect(launcher).toHaveTextContent("API key connected");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(launcher);
    const providersPanel = await screen.findByRole("dialog");
    expect(within(providersPanel).getByRole("tab", { name: "Cloud API" })).toBeInTheDocument();

    await user.click(within(providersPanel).getByRole("button", { name: /close/i }));
    // Closing may already unmount the dialog; assert the user-visible result.
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(launcher).toHaveTextContent("OpenAI · GPT-6.1 Sol");
    expect(launcher).toHaveTextContent("API key connected");
    await user.click(launcher);
    const reopenedPanel = await screen.findByRole("dialog");
    expect(within(reopenedPanel).getByRole("combobox", { name: "Model for OpenAI" })).toHaveValue(
      "GPT-6.1 Sol",
    );
  });

  it("does not expand then collapse while configured settings load", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    let resolveSettings: ((settings: typeof aiSettingsResponse) => void) | undefined;
    aiSettingsHandler = () =>
      new Promise((resolve) => {
        resolveSettings = resolve;
      });

    renderWithProviders();

    const launcher = await screen.findByRole("button", {
      name: "Choose provider and model",
    });
    expect(launcher).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    resolveSettings?.(aiSettingsResponse);

    await waitFor(() => {
      expect(
        screen.getByRole("button", {
          name: "Choose provider and model",
        }),
      ).toHaveTextContent("OpenAI · GPT-6.1 Sol");
    });
  });

  it("keeps a refreshed local agent inactive until the user selects it", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    expect(
      await within(providersPanel).findByRole("heading", {
        name: "Claude Code",
      }),
    ).toBeInTheDocument();
    expect(
      within(providersPanel).getByRole("button", {
        name: "Model for Claude Code",
      }),
    ).toHaveTextContent("Default");

    (invoke as ReturnType<typeof vi.fn>).mockClear();
    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Refresh Claude Code status",
      }),
    );

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("probe_agent_cli", {
        provider: "claude-code",
        refresh: true,
      });
    });
    await waitFor(() => {
      expect(within(providersPanel).getAllByText("Installed").length).toBeGreaterThan(0);
    });
    expect(
      (invoke as ReturnType<typeof vi.fn>).mock.calls.some(
        ([command]) => command === "update_ai_settings",
      ),
    ).toBe(false);

    fireEvent.keyDown(within(providersPanel).getByRole("button", { name: "Select Claude Code" }), {
      key: "Enter",
    });
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: false,
        provider: "claude-code",
        model: "",
      });
    });
  });

  it("shows the refreshed CLI account's models in the picker after a ready Refresh", async () => {
    agentCliProbeResponse = {
      state: "ready",
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    expect(
      await within(providersPanel).findByRole("heading", {
        name: "Claude Code",
      }),
    ).toBeInTheDocument();
    // Let the initial probes settle so the Refresh click reaches probeAgentCli.
    await waitFor(() => {
      expect(within(providersPanel).getAllByText("Installed").length).toBeGreaterThan(0);
    });

    // The CLI account changed outside the app. A ready Refresh must reload the
    // model cache, so the picker offers the new account's models instead of
    // the ones captured before the Refresh.
    const previousModels = providerModels["claude-code"];
    const refreshedAccountModels = [
      { id: "", name: "Default", recommended: true, cliDefault: true },
      { id: "sonnet", name: "Sonnet 5.5", recommended: false },
    ];
    claudeCodeModelsRestore = () => {
      providerModels["claude-code"] = previousModels;
    };
    modelDiscovery.fetchModels.mockImplementation(async (providerId: string) => {
      if (providerId === "claude-code") {
        providerModels["claude-code"] = refreshedAccountModels;
      }
      return providerModels[providerId] || [];
    });

    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Refresh Claude Code status",
      }),
    );

    await waitFor(() => {
      expect(modelDiscovery.fetchModels).toHaveBeenCalledWith("claude-code", undefined, {
        force: true,
      });
    });

    await user.click(within(providersPanel).getByRole("button", { name: "Model for Claude Code" }));
    const picker = await screen.findByRole("dialog", { name: "Choose a Claude Code model" });
    expect(
      within(picker).getByRole("button", { name: /^Sonnet 5\.5.*claude-code\/sonnet/i }),
    ).toBeInTheDocument();
    expect(within(picker).queryByRole("button", { name: /^Fable/i })).not.toBeInTheDocument();
    expect(within(picker).queryByRole("button", { name: /^Opus/i })).not.toBeInTheDocument();
  });

  it("keeps the previous model list in the picker when a Refresh fails", async () => {
    agentCliProbeResponse = {
      state: "ready",
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    expect(
      await within(providersPanel).findByRole("heading", {
        name: "Claude Code",
      }),
    ).toBeInTheDocument();
    // Let the initial probes settle so the CLI starts out ready and the
    // picker is enabled with the cached list.
    await waitFor(() => {
      expect(within(providersPanel).getAllByText("Installed").length).toBeGreaterThan(0);
    });

    // The Refresh probe itself fails; the previously probed status and the
    // cached model list must survive it.
    agentCliProbeHandler = () => Promise.reject(new Error("probe failed"));
    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Refresh Claude Code status",
      }),
    );

    await user.click(within(providersPanel).getByRole("button", { name: "Model for Claude Code" }));
    const picker = await screen.findByRole("dialog", { name: "Choose a Claude Code model" });
    expect(within(picker).getByRole("button", { name: /^Fable/i })).toBeInTheDocument();
    expect(within(picker).getByRole("button", { name: /^Sonnet/i })).toBeInTheDocument();
    expect(within(picker).getByRole("button", { name: /^Opus/i })).toBeInTheDocument();
  });

  it("opens the API key modal from a cloud provider row", async () => {
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Add Anthropic API key",
      }),
    );

    await waitFor(() => {
      expect(screen.getByRole("dialog")).toBeInTheDocument();
      expect(screen.getByText("Add Anthropic API Key")).toBeInTheDocument();
      expect(screen.getByLabelText("API Key")).toBeInTheDocument();
    });
  });

  it("shows installed local agents without an API key flow", async () => {
    agentCliProbeResponse = {
      state: "ready",
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    expect(
      await within(providersPanel).findByRole("heading", {
        name: "Claude Code",
      }),
    ).toBeInTheDocument();
    for (const providerName of ["Codex", "OpenCode"]) {
      expect(
        within(providersPanel).getByRole("heading", { name: providerName }),
      ).toBeInTheDocument();
    }
    expect(within(providersPanel).queryByRole("heading", { name: "Amp" })).not.toBeInTheDocument();
    expect(
      within(providersPanel).queryByRole("heading", { name: "Kilo Code" }),
    ).not.toBeInTheDocument();
    expect(within(providersPanel).getAllByText("Installed").length).toBeGreaterThan(0);
    expect(
      within(providersPanel).getAllByRole("button", { name: /refresh/i }).length,
    ).toBeGreaterThan(0);
    await user.click(within(providersPanel).getByRole("button", { name: /close/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.queryByLabelText("API Key")).not.toBeInTheDocument();
  });

  it("keeps model controls stable during initial probes", async () => {
    agentCliProbeHandler = () => Promise.race<typeof agentCliProbeResponse>([]);
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    expect(within(providersPanel).getAllByText("Checking installation…").length).toBeGreaterThan(0);
    expect(
      within(providersPanel).getByRole("button", {
        name: "Model for Claude Code",
      }),
    ).toBeDisabled();
    expect(within(providersPanel).queryByText("Checking support…")).not.toBeInTheDocument();
  });

  it("keeps ready controls mounted while a status refresh is pending", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
      supportsFastMode: true,
    };
    agentCliProbeHandler = (args) =>
      args?.refresh
        ? Promise.race<typeof agentCliProbeResponse>([])
        : Promise.resolve(agentCliProbeResponse);

    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    const modelButton = await within(providersPanel).findByRole("button", {
      name: "Model for Claude Code",
    });
    expect(modelButton).toBeEnabled();

    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Refresh Claude Code status",
      }),
    );
    expect(modelButton).toBeEnabled();
    expect(within(providersPanel).getByText("Installed · Refreshing…")).toBeInTheDocument();
  });

  it("asks for one of the latest pi models when pi reports no usable default, and the row can't save nothing", async () => {
    agentCliProbeResponse = { state: "ready", reasoningLevels: [], supportsFastMode: false };
    const listed = providerModels.pi;
    providerModels.pi = listed.filter((model) => !model.cliDefault);
    aiSettingsResponse = {
      ...baseAISettings,
      provider: "pi",
      model: "openai/gpt-5-sol",
      modelsByProvider: { pi: "openai/gpt-5-sol" },
    };
    try {
      const user = userEvent.setup();
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();
      await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
      const picker = await within(providersPanel).findByRole("button", { name: "Model for pi" });
      await waitFor(() => expect(picker).toHaveTextContent("Choose one of the latest models"));
      expect(providersPanel.textContent).not.toMatch(/gpt-5-sol|GPT 5 Sol|retired|no longer|unavailable/i);
      const row = within(providersPanel).getByRole("button", { name: "Select pi" });
      fireEvent.click(row);
      fireEvent.keyDown(row, { key: "Enter" });
      expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());
    } finally {
      providerModels.pi = listed;
    }
  });

  it("persists the selected local-agent thinking level", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["off", "low", "medium"],
      supportsFastMode: false,
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    await user.click(await within(providersPanel).findByRole("button", { name: "Select pi" }));
    await user.click(
      await within(providersPanel).findByRole("combobox", {
        name: "Thinking for pi",
      }),
    );
    expect(screen.queryByRole("option", { name: "High" })).not.toBeInTheDocument();
    await user.click(await screen.findByRole("option", { name: "Medium" }));

    expect(invoke).toHaveBeenCalledWith("update_agent_cli_reasoning", {
      provider: "pi",
      reasoning: "medium",
    });
  });

  it("persists native fast mode only when the CLI adapter supports it", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
      supportsFastMode: true,
    };
    agentCliProbeHandler = (args) =>
      Promise.resolve({
        ...agentCliProbeResponse,
        supportsFastMode: args?.provider === "claude-code",
      });
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    // Base UI routes the switch's accessible name through a hidden input,
    // so query by role within the Local Agents tab (only Claude Code exposes
    // fast mode here; pi does not).
    const fastModeSwitch = await waitFor(() => within(providersPanel).getByRole("switch"), {
      timeout: 3000,
    });
    await user.click(fastModeSwitch);

    expect(invoke).toHaveBeenCalledWith("update_agent_cli_fast_mode", {
      provider: "claude-code",
      enabled: true,
    });
    expect(
      within(providersPanel).queryByRole("switch", {
        name: "Fast mode for pi",
      }),
    ).not.toBeInTheDocument();
  });

  it("auto-selects the recommended model and turns Polish on after guided key validation", async () => {
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("button", { name: "Add OpenAI API key" }));
    await user.type(await screen.findByLabelText("API Key"), "openai-key");
    await user.click(screen.getByRole("button", { name: "Save API Key" }));

    await waitFor(() => {
      expect(saveApiKey).toHaveBeenCalledWith("openai", "openai-key");
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: true,
        provider: "openai",
        model: "gpt-6.1-sol",
      });
      expect(toast.success).toHaveBeenCalledWith("Polish on");
    });
    expect(invoke).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
  });

  it("keeps a loaded key-based provider connected when backend AI readiness is ready", async () => {
    readinessState.value = { ai_ready: true };
    aiSettingsResponse = {
      ...enabledAISettings,
      provider: "anthropic",
      model: "claude-sonnet-5-5",
      modelsByProvider: { anthropic: "claude-sonnet-5-5" },
    };
    vi.mocked(hasApiKey).mockResolvedValue(false);

    renderWithProviders();

    await waitFor(() => {
      const polishSwitch = screen.getByRole("switch", { name: "Enable AI Polish" });
      const providerSummary = screen.getByRole("button", {
        name: "Choose provider and model",
      });
      expect(polishSwitch).toBeChecked();
      expect(polishSwitch).not.toHaveAttribute("aria-disabled", "true");
      expect(providerSummary).toHaveTextContent("Anthropic · Claude Sonnet 5.5");
      expect(providerSummary).toHaveTextContent("API key connected");
    });
  });

  it("uses executable detection as local agent readiness", async () => {
    readinessState.value = { ai_ready: true };
    aiSettingsResponse = {
      ...enabledAISettings,
      provider: "claude-code",
      model: "haiku",
      modelsByProvider: { "claude-code": "haiku" },
    };
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    vi.mocked(hasApiKey).mockResolvedValue(false);

    renderWithProviders();

    await waitFor(() => {
      const polishSwitch = screen.getByRole("switch", { name: "Enable AI Polish" });
      expect(polishSwitch).not.toHaveAttribute("aria-disabled", "true");
    });
  });

  it("shows the connected status line when Polish is configured but off", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );

    renderWithProviders();

    await waitFor(() => {
      const providerSummary = screen.getByRole("button", {
        name: "Choose provider and model",
      });
      expect(providerSummary).toHaveTextContent("OpenAI · GPT-6.1 Sol");
      expect(providerSummary).toHaveTextContent("API key connected");
      expect(screen.queryByText(/Connect a cloud API key/i)).not.toBeInTheDocument();
    });
    expect(screen.queryByRole("region", { name: "Corrections" })).not.toBeInTheDocument();

    const providersPanel = await getProviderSetupPanel();
    expect(
      within(providersPanel).getByRole("heading", {
        name: "Choose provider & model",
      }),
    ).toBeInTheDocument();
  });

  it("keeps the simple Polish surface free of paywall or locked cues", async () => {
    const { container } = renderWithProviders();

    expect(
      await screen.findByRole("button", {
        name: "Choose provider and model",
      }),
    ).toBeInTheDocument();
    expect(screen.getByText(/Connect a cloud API key or a local CLI agent/i)).toBeInTheDocument();
    expect(container.querySelector(".lucide-lock")).toBeNull();
    expect(screen.queryByText(/premium|paywall|locked/i)).not.toBeInTheDocument();
  });

  it("hides specific language selection when Polish Off is loaded", async () => {
    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_settings") {
          return Promise.resolve({
            ...baseAppSettings,
            final_text_language: "fr",
            transcription_task: "transcribe",
          });
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve({ preset: "PersonalDictation" });
        }
        if (cmd === "get_writing_settings") {
          return Promise.resolve(defaultWritingSettings);
        }
        if (cmd === "get_ai_settings") {
          return Promise.resolve(baseAISettings);
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          return Promise.resolve({ ...baseAISettings, provider });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        return Promise.resolve(undefined);
      },
    );

    const user = userEvent.setup();
    renderWithProviders();
    await openModes(user);

    expect(await screen.findByRole("button", { name: "Same as transcript" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Specific language" })).toBeDisabled();
    expect(screen.queryByRole("combobox", { name: /language/i })).not.toBeInTheDocument();
  });

  it("uses the non-AI preset when Polish is turned off", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: true };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve({ preset: "Writing" });
        }
        if (cmd === "get_ai_settings") {
          return Promise.resolve(aiSettingsResponse);
        }
        if (cmd === "update_ai_settings") {
          aiSettingsResponse = {
            ...aiSettingsResponse,
            ...(args as typeof aiSettingsResponse),
          };
          return Promise.resolve(undefined);
        }
        if (cmd === "update_enhancement_options") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_settings") {
          return Promise.resolve({
            ...baseAppSettings,
            final_text_language: "fr",
            transcription_task: "transcribe",
          });
        }
        if (cmd === "get_writing_settings") {
          return Promise.resolve({
            replacements: [],
            custom_words: [],
            snippets: [],
            context_policy: "off",
          });
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          return Promise.resolve({
            ...aiSettingsResponse,
            provider,
            hasApiKey: provider === "openai",
          });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        if (cmd === "cache_ai_api_key") {
          return Promise.resolve(undefined);
        }
        return Promise.resolve(undefined);
      },
    );

    const user = userEvent.setup();
    renderWithProviders();

    const aiToggle = await screen.findByRole("switch", { name: "Enable AI Polish" });
    await waitFor(() => expect(aiToggle).toBeEnabled());
    await user.click(aiToggle);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_enhancement_options", {
        options: { preset: "PersonalDictation" },
      });
      expect(invoke).toHaveBeenCalledWith("save_settings", {
        settings: expect.objectContaining({
          final_text_language: "same_as_transcript",
        }),
        changedKeys: expect.arrayContaining(["final_text_language"]),
      });
      expect(toast.success).toHaveBeenCalledWith("Polish off");
    });
  });

  it.each([
    ["Clean", "CleanDictation"],
    ["Message", "Message"],
  ])("shows the %s style Polish was turned on with, without overwriting it", async (label, preset) => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();

    const aiToggle = await screen.findByRole("switch", { name: "Enable AI Polish" });
    await waitFor(() => expect(aiToggle).toBeEnabled());
    enhancementOptionsResponse = { preset };
    await user.click(aiToggle);

    const styles = await screen.findByRole("group", { name: "Default style" });
    await waitFor(() =>
      expect(within(styles).getByRole("button", { name: label })).toHaveAttribute("aria-pressed", "true"),
    );
    expect(invoke).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
  });

  it("saves custom provider setup without enabling Polish", async () => {
    aiSettingsResponse = { ...baseAISettings, provider: "", model: "" };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Configure Custom (OpenAI-compatible)",
      }),
    );
    await user.type(await screen.findByLabelText("Model ID"), "local-model");
    await user.click(screen.getByRole("button", { name: "Test" }));

    await waitFor(() => {
      expect(screen.getByText("Connection successful")).toBeInTheDocument();
    });

    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: false,
        provider: "custom",
        model: "local-model",
      });
    });
    expect(invoke).not.toHaveBeenCalledWith("update_enhancement_options", {
      options: { preset: "CleanDictation" },
    });
  });

  it("saves final text language changes through save_settings", async () => {
    aiSettingsResponse = enabledAISettings;
    enhancementOptionsResponse = { preset: "CleanDictation" };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();
    await openModes(user);

    await user.click(await screen.findByRole("button", { name: "Specific language" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("save_settings", {
        settings: expect.objectContaining({
          final_text_language: "en",
          transcription_task: "translate_to_english",
        }),
        changedKeys: expect.arrayContaining(["final_text_language"]),
      });
    });
  });

  it("defaults nearby text on for old settings and saves opt-out and opt-in", async () => {
    aiSettingsResponse = enabledAISettings;
    enhancementOptionsResponse = { preset: "CleanDictation" };
    vi.mocked(hasApiKey).mockResolvedValue(true);
    const user = userEvent.setup();
    renderWithProviders();
    await openModes(user);

    const toggle = screen.getByRole("switch", { name: "Use nearby text" });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    await user.click(toggle);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("save_settings", {
        settings: expect.objectContaining({ polish_context_enabled: false }),
        changedKeys: ["polish_context_enabled"],
      });
      expect(toggle.getAttribute("aria-checked")).toBe("false");
    });
    await user.click(toggle);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("save_settings", {
        settings: expect.objectContaining({ polish_context_enabled: true }),
        changedKeys: ["polish_context_enabled"],
      });
      expect(toggle.getAttribute("aria-checked")).toBe("true");
    });
  });

  it("renders the task-led Polish hierarchy", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    expect(await screen.findByRole("region", { name: "Provider" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Choose provider and model" })).toBeInTheDocument();

    await openModes(user);
    expect(await screen.findByText("Default style")).toBeInTheDocument();
    expect(screen.getByText("Per-app styles")).toBeInTheDocument();
  });

  it("does not render a context_policy control after the app-hint removal", async () => {
    renderWithProviders();

    expect(await screen.findByRole("region", { name: "Provider" })).toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Context-aware cleanup" })).not.toBeInTheDocument();
  });

  it("renders deterministic editors in their own tabs with AI off", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    await openPolishTab(user, "Dictionary");
    expect(await screen.findByRole("heading", { name: "Dictionary" })).toBeInTheDocument();
    await openPolishTab(user, "Corrections");
    expect(screen.getByRole("region", { name: "Corrections" })).toBeInTheDocument();
    await openPolishTab(user, "Snippets");
    expect(await screen.findByRole("region", { name: "Snippets" })).toBeInTheDocument();
  });

  it("keeps AiProviderStatus single-sourced and drops removed writing fields on merge", () => {
    const projectRoot = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "..",
      "..",
      "..",
      "..",
    );
    const aiSrc = readFileSync(path.join(projectRoot, "src/types/ai.ts"), "utf8");
    const providersSrc = readFileSync(path.join(projectRoot, "src/types/providers.ts"), "utf8");
    expect(providersSrc).toMatch(/export type AiProviderStatus/);
    expect(aiSrc).not.toMatch(/AiProviderStatus/);

    const legacy = {
      replacements: [{ from: "x", to: "y", language: null, enabled: true }],
      custom_words: [],
      snippets: [],
      context_policy: "app_hint_only",
      voice_commands: [{ phrase: "insert comma", output: "comma", enabled: true }],
    } as unknown as Partial<typeof defaultWritingSettings>;
    const merged = mergeWritingSettings(legacy);
    expect(merged.replacements).toHaveLength(1);
    expect(merged.app_formatting_rules).toEqual([]);
    expect("context_policy" in merged).toBe(false);
    expect("voice_commands" in merged).toBe(false);
    expect(mergeWritingSettings({})).toEqual(defaultWritingSettings);
  });

  it("deletes the unused ProviderCard component", () => {
    const projectRoot = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      "..",
      "..",
      "..",
      "..",
    );
    expect(() =>
      readFileSync(path.join(projectRoot, "src/components/ProviderCard.tsx"), "utf8"),
    ).toThrow();
  });

  it("does not persist placeholder writing settings before backend settings load", async () => {
    const user = userEvent.setup();
    let resolveWritingSettings: (settings: typeof defaultWritingSettings) => void = () => {};
    const loadedWritingSettings = {
      ...defaultWritingSettings,
      replacements: [
        {
          from: "voice typer",
          to: "Voicetypr",
          language: null,
          enabled: true,
        },
      ],
    };
    const writingSettingsPromise = new Promise<typeof defaultWritingSettings>((resolve) => {
      resolveWritingSettings = resolve;
    });

    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_settings") {
          return Promise.resolve(baseAppSettings);
        }
        if (cmd === "save_settings") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve({ preset: "PersonalDictation" });
        }
        if (cmd === "update_enhancement_options") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_writing_settings") {
          return writingSettingsPromise;
        }
        if (cmd === "update_writing_settings") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_ai_settings") {
          return Promise.resolve(aiSettingsResponse);
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          return Promise.resolve({ ...aiSettingsResponse, provider });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        if (cmd === "update_ai_settings") {
          aiSettingsResponse = {
            ...aiSettingsResponse,
            ...(args as typeof aiSettingsResponse),
          };
          return Promise.resolve(undefined);
        }
        if (cmd === "cache_ai_api_key") {
          return Promise.resolve(undefined);
        }
        return Promise.resolve(undefined);
      },
    );

    renderWithProviders();
    await openPolishTab(user, "Corrections");

    const addRuleButton = await screen.findByRole("button", {
      name: /add rule/i,
    });
    expect(addRuleButton).toBeDisabled();
    fireEvent.click(addRuleButton);
    expect(
      (invoke as ReturnType<typeof vi.fn>).mock.calls.some(
        ([cmd, args]) =>
          cmd === "update_writing_settings" &&
          (args as { settings?: typeof defaultWritingSettings })?.settings?.replacements.length ===
            0,
      ),
    ).toBe(false);

    resolveWritingSettings(loadedWritingSettings);
    await waitFor(() => expect(addRuleButton).toBeEnabled());
    await user.click(addRuleButton);
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText("Match"), { target: { value: "new phrase" } });
    fireEvent.change(screen.getByLabelText("Replace"), { target: { value: "new text" } });
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ replacements: [
        ...loadedWritingSettings.replacements,
        expect.objectContaining({ from: "new phrase", to: "new text", enabled: true }),
      ] }),
    }));
  });

  it("adds an app mode override and persists writing settings", async () => {
    const user = userEvent.setup();
    renderWithProviders();
    await openModes(user);

    const addOverride = await screen.findByRole("button", { name: /add override/i });
    await waitFor(() => expect(addOverride).toBeEnabled());
    await user.click(addOverride);

    const appInput = await screen.findByPlaceholderText("App name, e.g. Slack");
    await user.type(appInput, "Slack");

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
        settings: expect.objectContaining({
          app_formatting_rules: [
            expect.objectContaining({
              app_name: "Slack",
              preset: "PersonalDictation",
              enabled: true,
            }),
          ],
        }),
      });
    });
  });

  it("adds a text replacement row and persists writing settings", async () => {
    const user = userEvent.setup();
    renderWithProviders();
    await openPolishTab(user, "Corrections");

    await addCorrection(user, "new phrase");
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ replacements: [expect.objectContaining({ from: "new phrase", to: "replacement", enabled: true })] }),
    }));
  });

  it("coalesces rapid writing settings saves so the latest edit wins on disk", async () => {
    const user = userEvent.setup();
    let resolveFirstSave: (() => void) | undefined;
    const firstSaveGate = new Promise<void>((resolve) => {
      resolveFirstSave = resolve;
    });
    let firstSaveStarted = false;

    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_settings") {
          return Promise.resolve(baseAppSettings);
        }
        if (cmd === "save_settings") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve({ preset: "PersonalDictation" });
        }
        if (cmd === "update_enhancement_options") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_writing_settings") {
          return Promise.resolve(defaultWritingSettings);
        }
        if (cmd === "update_writing_settings") {
          if (!firstSaveStarted) {
            firstSaveStarted = true;
            return firstSaveGate.then(() => Promise.resolve(undefined));
          }
          return Promise.resolve(undefined);
        }
        if (cmd === "get_ai_settings") {
          return Promise.resolve(aiSettingsResponse);
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          return Promise.resolve({ ...aiSettingsResponse, provider });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        if (cmd === "update_ai_settings") {
          aiSettingsResponse = {
            ...aiSettingsResponse,
            ...(args as typeof aiSettingsResponse),
          };
          return Promise.resolve(undefined);
        }
        if (cmd === "cache_ai_api_key") {
          return Promise.resolve(undefined);
        }
        return Promise.resolve(undefined);
      },
    );

    renderWithProviders();
    await openPolishTab(user, "Corrections");

    await addCorrection(user, "first");
    await addCorrection(user, "second");

    resolveFirstSave?.();

    await waitFor(() => {
      const updateCalls = (invoke as ReturnType<typeof vi.fn>).mock.calls.filter(
        ([cmd]) => cmd === "update_writing_settings",
      );
      expect(updateCalls).toHaveLength(2);
      expect(updateCalls[1]?.[1]).toEqual({
        settings: expect.objectContaining({
          replacements: expect.arrayContaining([
            expect.objectContaining({ enabled: true }),
            expect.objectContaining({ enabled: true }),
          ]),
        }),
      });
    });
  });

  it("saves each queued writing settings snapshot instead of the latest ref for every save", async () => {
    const user = userEvent.setup();
    renderWithProviders();
    await openPolishTab(user, "Corrections");

    await addCorrection(user, "first");
    await addCorrection(user, "second");

    await waitFor(() => {
      const updateCalls = (invoke as ReturnType<typeof vi.fn>).mock.calls.filter(
        ([cmd]) => cmd === "update_writing_settings",
      );
      expect(updateCalls).toHaveLength(2);
      expect(
        (updateCalls[0]![1] as { settings: typeof defaultWritingSettings }).settings.replacements,
      ).toHaveLength(1);
      expect(
        (updateCalls[1]![1] as { settings: typeof defaultWritingSettings }).settings.replacements,
      ).toHaveLength(2);
    });
  });

  it("does not roll back writing settings when an older queued save fails after a newer edit", async () => {
    const user = userEvent.setup();
    let rejectFirstSave: (() => void) | undefined;
    const firstSaveGate = new Promise<void>((_, reject) => {
      rejectFirstSave = () => reject(new Error("stale save failed"));
    });
    let saveCount = 0;

    (invoke as ReturnType<typeof vi.fn>).mockImplementation(
      (cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "list_ai_providers") {
          return Promise.resolve(providerListResponse);
        }
        if (cmd === "get_settings") {
          return Promise.resolve(baseAppSettings);
        }
        if (cmd === "save_settings") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_enhancement_options") {
          return Promise.resolve({ preset: "PersonalDictation" });
        }
        if (cmd === "update_enhancement_options") {
          return Promise.resolve(undefined);
        }
        if (cmd === "get_writing_settings") {
          return Promise.resolve(defaultWritingSettings);
        }
        if (cmd === "update_writing_settings") {
          saveCount += 1;
          return saveCount === 1 ? firstSaveGate : Promise.resolve(undefined);
        }
        if (cmd === "get_ai_settings") {
          return Promise.resolve(aiSettingsResponse);
        }
        if (cmd === "get_ai_settings_for_provider") {
          const provider = (args as { provider?: string })?.provider || "";
          return Promise.resolve({ ...aiSettingsResponse, provider });
        }
        if (cmd === "get_openai_config") {
          return Promise.resolve({ baseUrl: "https://api.openai.com/v1" });
        }
        if (cmd === "update_ai_settings") {
          aiSettingsResponse = {
            ...aiSettingsResponse,
            ...(args as typeof aiSettingsResponse),
          };
          return Promise.resolve(undefined);
        }
        if (cmd === "cache_ai_api_key") {
          return Promise.resolve(undefined);
        }
        return Promise.resolve(undefined);
      },
    );

    renderWithProviders();
    await openPolishTab(user, "Corrections");

    await addCorrection(user, "first");
    await waitFor(() => expect(saveCount).toBe(1));
    await addCorrection(user, "second");
    rejectFirstSave?.();

    await waitFor(() => {
      expect(saveCount).toBe(2);
      expect(screen.getByRole("button", { name: "Delete row 2" })).toBeInTheDocument();
    });
    expect(toast.error).not.toHaveBeenCalledWith("stale save failed");
  });

  it("rolls back optimistic writing settings when save fails", async () => {
    const user = userEvent.setup();
    rejectWritingSettingsUpdate = true;
    renderWithProviders();
    await openPolishTab(user, "Corrections");

    await addCorrection(user, "failure case");
    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith("disk full");
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "Delete row 1" })).not.toBeInTheDocument();
    });
  });

  it("restores a remembered model when saving an API key for another cloud provider", async () => {
    aiSettingsResponse = {
      ...enabledAISettings,
      enabled: false,
      modelsByProvider: {
        openai: "gpt-6.1-sol",
        gemini: "gemini-3.8-flash",
      },
    };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();

    await user.click(await screen.findByRole("button", { name: "Choose provider and model" }));

    await user.click(await screen.findByRole("button", { name: "Add Google Gemini API key" }));
    await user.type(await screen.findByLabelText("API Key"), "gemini-key");
    await user.click(screen.getByRole("button", { name: "Save API Key" }));

    await waitFor(() => {
      expect(saveApiKey).toHaveBeenCalledWith("gemini", "gemini-key");
      expect(screen.getByRole("combobox", { name: "Model for Google Gemini" })).toHaveValue(
        "Gemini 3.8 Flash",
      );
    });
  });

  it("surfaces model reselection and clears it when a replacement is chosen", async () => {
    aiSettingsResponse = {
      ...enabledAISettings,
      model: "",
      modelsByProvider: {},
      aiModelNeedsReselection: true,
    };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    const user = userEvent.setup();
    renderWithProviders();

    const providersPanel = await getProviderSetupPanel();
    expect(
      within(providersPanel).getByText(
        "Choose one of the latest models to continue.",
      ),
    ).toBeInTheDocument();
    await user.click(within(providersPanel).getByRole("combobox", { name: "Model for OpenAI" }));
    await user.click(await screen.findByRole("option", { name: /GPT-6.1 Sol/i }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: true,
        provider: "openai",
        model: "gpt-6.1-sol",
      });
      expect(aiSettingsResponse.aiModelNeedsReselection).toBe(false);
    });
  });

  it("shows the provider's current default for a saved model it no longer lists, without saying so", async () => {
    aiSettingsResponse = {
      ...enabledAISettings,
      model: "gpt-5-sol",
      modelsByProvider: { openai: "gpt-5-sol" },
    };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );
    renderWithProviders();

    const providersPanel = await getProviderSetupPanel();
    expect(within(providersPanel).getByRole("combobox", { name: "Model for OpenAI" })).toHaveValue("GPT-6.1 Sol");
    expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());
    expect(document.body.textContent).not.toMatch(/retired|no longer|unavailable|removed|gpt-5-sol/i);
  });

  it("documents cloud and isolated local-agent setup in the guide", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    await user.click(await screen.findByRole("button", { name: /polish guide/i }));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/cloud API or isolated local agent/i)).toBeInTheDocument();
    expect(within(dialog).getAllByText(/exact replacements/i)).not.toHaveLength(0);
  });

  it("uses a searchable model dialog and supported effort levels for Claude CLI", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    expect(await within(providersPanel).findAllByText("Installed")).not.toHaveLength(0);
    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Model for Claude Code",
      }),
    );
    const modelDialog = await screen.findByRole("dialog", {
      name: "Choose a Claude Code model",
    });
    await user.type(
      within(modelDialog).getByRole("textbox", {
        name: "Search Claude Code models",
      }),
      "sonnet",
    );
    await user.click(
      within(modelDialog).getByRole("button", {
        name: /Sonnet.*claude-code\/sonnet/i,
      }),
    );

    expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
      enabled: false,
      provider: "claude-code",
      model: "sonnet",
    });
    expect(
      within(providersPanel).getByRole("combobox", {
        name: "Effort for Claude Code",
      }),
    ).toHaveTextContent("Low");
  });

  it("restores the selected local agent and model after remount", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    const user = userEvent.setup();
    const firstRender = renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    await user.click(
      within(providersPanel).getByRole("button", {
        name: "Model for Claude Code",
      }),
    );
    await user.click(
      within(await screen.findByRole("dialog")).getByRole("button", {
        name: /Sonnet.*claude-code\/sonnet/i,
      }),
    );
    await waitFor(() => {
      expect(aiSettingsResponse.provider).toBe("claude-code");
      expect(aiSettingsResponse.model).toBe("sonnet");
    });

    firstRender.unmount();
    renderWithProviders();
    const restoredLauncher = await screen.findByRole("button", {
      name: "Choose provider and model",
    });
    expect(restoredLauncher).toHaveTextContent("Claude Code");
    expect(restoredLauncher).toHaveTextContent("Sonnet");

    const restoredPanel = await getProviderSetupPanel();
    await user.click(within(restoredPanel).getByRole("tab", { name: "Local Agents" }));
    expect(
      await within(restoredPanel).findByRole("heading", {
        name: "Claude Code",
      }),
    ).toBeInTheDocument();
    expect(
      within(restoredPanel).getByRole("button", {
        name: "Model for Claude Code",
      }),
    ).toHaveTextContent("Sonnet");
    expect(
      within(restoredPanel).getByRole("combobox", {
        name: "Effort for Claude Code",
      }),
    ).toHaveTextContent("Low");
  });

  it("keeps an undiscovered saved local model label truthful", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    aiSettingsResponse = {
      ...baseAISettings,
      provider: "claude-code",
      model: "legacy-model",
      modelsByProvider: { "claude-code": "legacy-model" },
    };
    const user = userEvent.setup();
    renderWithProviders();

    const providerSummary = await screen.findByRole("button", {
      name: "Choose provider and model",
    });
    expect(providerSummary).toHaveTextContent("Claude Code · Legacy Model · Effort low");
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    const modelButton = await within(providersPanel).findByRole("button", {
      name: "Model for Claude Code",
    });
    expect(modelButton).toHaveTextContent("Legacy Model");
    expect(modelButton).not.toHaveTextContent("CLI default");
  });

  it("persists the named pi CLI default as an empty model id", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["off", "low", "medium"],
    };
    aiSettingsResponse = {
      ...baseAISettings,
      provider: "pi",
      model: "openai/gpt-6.1-sol",
      modelsByProvider: { pi: "openai/gpt-6.1-sol" },
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providerSummary = await screen.findByRole("button", {
      name: "Choose provider and model",
    });
    expect(providerSummary).toHaveTextContent("pi · GPT-6.1 Sol · Thinking off");
    const providersPanel = await getProviderSetupPanel();

    const piModel = await within(providersPanel).findByRole("button", {
      name: "Model for pi",
    });
    expect(piModel).toHaveTextContent("GPT-6.1 Sol");
    await user.click(piModel);
    await user.click(
      await screen.findByRole("button", {
        name: /^Default.*pi\/default/i,
      }),
    );

    expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
      enabled: false,
      provider: "pi",
      model: "",
    });
    expect(
      within(providersPanel).getByRole("combobox", { name: "Thinking for pi" }),
    ).toHaveTextContent("Off");
  });

  it("discovers local-agent models when its picker is opened", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["off", "low", "medium"],
    };
    modelDiscovery.hiddenProviders.add("pi");
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    const piModel = await within(providersPanel).findByRole("button", {
      name: "Model for pi",
    });
    expect(modelDiscovery.fetchModels).not.toHaveBeenCalledWith("pi");

    await user.click(piModel);

    await waitFor(() => {
      expect(modelDiscovery.fetchModels).toHaveBeenCalledWith("pi");
    });
  });

  it("shows discovered Codex models beside its current default", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["off", "low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));
    await user.click(await within(providersPanel).findByRole("button", { name: "Select Codex" }));

    const codexModel = await within(providersPanel).findByRole("button", {
      name: "Model for Codex",
    });
    expect(codexModel).toHaveTextContent("Default");
    await user.click(codexModel);
    const modelDialog = await screen.findByRole("dialog", {
      name: "Choose a Codex model",
    });
    expect(
      within(modelDialog).getByRole("button", {
        name: /^Default.*codex\/default/i,
      }),
    ).toBeInTheDocument();
    expect(
      within(modelDialog).getByRole("button", {
        name: /^Opus 5.5.*codex\/claude-opus-5-5.*Reasoning/i,
      }),
    ).toBeInTheDocument();
    await user.type(
      within(modelDialog).getByRole("textbox", { name: "Search Codex models" }),
      "gpt-6.1",
    );
    expect(
      within(modelDialog).getByRole("button", {
        name: /^GPT-6.1 Sol.*codex\/gpt-6.1-sol.*Reasoning/i,
      }),
    ).toBeInTheDocument();
    expect(
      within(modelDialog).queryByRole("button", {
        name: /^Claude Sonnet 5\.5/i,
      }),
    ).not.toBeInTheDocument();
    await user.click(
      within(modelDialog).getByRole("button", {
        name: /^GPT-6.1 Sol.*codex\/gpt-6.1-sol.*Reasoning/i,
      }),
    );

    expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
      enabled: false,
      provider: "codex",
      model: "gpt-6.1-sol",
    });
  });


  it("exposes fx as a local agent without unsupported reasoning or fast controls", async () => {
    agentCliProbeHandler = (args) =>
      Promise.resolve(
        args?.provider === "fx"
          ? { state: "ready", reasoningLevels: [], supportsFastMode: false }
          : { state: "missing", reasoningLevels: [], supportsFastMode: false },
      );
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    const fxModel = await within(providersPanel).findByRole("button", {
      name: "Model for fx",
    });
    expect(fxModel).toHaveTextContent("Default");
    expect(
      within(providersPanel).queryByRole("combobox", { name: "Thinking for fx" }),
    ).not.toBeInTheDocument();
    expect(
      within(providersPanel).queryByRole("switch", { name: "Fast mode for fx" }),
    ).not.toBeInTheDocument();

    await user.click(fxModel);
    const modelDialog = await screen.findByRole("dialog", { name: "Choose a fx model" });
    await user.click(
      within(modelDialog).getByRole("button", {
        name: /^GPT-5\.3 Codex.*openai\/gpt-5\.3-codex.*Reasoning/i,
      }),
    );

    expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
      enabled: false,
      provider: "fx",
      model: "openai/gpt-5.3-codex",
    });
  });

  it("probes local agents only when their setup tab is opened", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    expect(vi.mocked(invoke).mock.calls.some(([command]) => command === "probe_agent_cli")).toBe(
      false,
    );

    await user.click(within(providersPanel).getByRole("tab", { name: "Local Agents" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("probe_agent_cli", {
        provider: "claude-code",
        refresh: false,
      });
    });

    expect(
      vi
        .mocked(invoke)
        .mock.calls.some(
          ([command, args]) =>
            command === "list_provider_models" &&
            isAgentCliProviderForTest((args as { provider?: string })?.provider ?? ""),
        ),
    ).toBe(false);
  });

  describe("Polish failure banner", () => {
    const authCopy = "Polish failed. Your API key was rejected. Update it in provider settings.";

    const updatePolishError = (name: string, payload: unknown) => {
      act(() => {
        const { setPolishError, clearPolishError } = useEnhancementsStore.getState();
        if (name === "enhancing-completed") {
          clearPolishError();
        } else if (name === "ai-enhancement-auth-error" && typeof payload === "string") {
          setPolishError("auth", payload);
        } else if (
          name === "enhancing-failed" &&
          payload &&
          typeof payload === "object" &&
          "message" in payload &&
          typeof payload.message === "string"
        ) {
          setPolishError("generic", payload.message);
        }
      });
    };

    it("shows the inline banner with auth copy when an auth error fires", async () => {
      renderWithProviders();

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");

      expect(screen.getByText(authCopy)).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: "Dismiss Polish error",
        }),
      ).toBeInTheDocument();
    });

    it("shows the failure message for a generic polish error", async () => {
      renderWithProviders();

      updatePolishError("enhancing-failed", {
        category: "service_unavailable",
        message: "AI service unavailable",
      });

      expect(screen.getByText("AI service unavailable")).toBeInTheDocument();
    });

    it("dismisses the banner", async () => {
      const user = userEvent.setup();
      renderWithProviders();

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(screen.getByText(authCopy)).toBeInTheDocument();

      await user.click(
        screen.getByRole("button", {
          name: "Dismiss Polish error",
        }),
      );

      expect(screen.queryByText(authCopy)).not.toBeInTheDocument();
    });

    it("clears the banner when a polish run completes", async () => {
      renderWithProviders();

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(screen.getByText(authCopy)).toBeInTheDocument();

      updatePolishError("enhancing-completed", null);

      await waitFor(() => {
        expect(screen.queryByText(authCopy)).not.toBeInTheDocument();
      });
    });

    it("keeps the banner across remounts (tab switches) until dismissed", async () => {
      const view = renderWithProviders();

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(screen.getByText(authCopy)).toBeInTheDocument();

      act(() => {
        view.unmount();
      });
      renderWithProviders();

      await waitFor(() => {
        expect(screen.getByText(authCopy)).toBeInTheDocument();
      });
    });
  });

  describe("native provider effort and fast mode", () => {
    const emitEvent = (name: string, payload: unknown) => {
      act(() => {
        void eventListeners.get(name)?.({ payload });
      });
    };

    it("shows and persists an effort level for native models that support it", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        reasoningByProvider: { openai: "minimal" },
      };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai",
      );
      const user = userEvent.setup();
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      const effortSelect = await within(providersPanel).findByRole("combobox", {
        name: "Effort for OpenAI",
      });
      expect(effortSelect).toHaveTextContent("Minimal");

      await user.click(effortSelect);
      await user.click(await screen.findByRole("option", { name: "High" }));

      expect(invoke).toHaveBeenCalledWith("update_native_ai_reasoning", {
        provider: "openai",
        reasoning: "high",
      });
      await waitFor(() => expect(effortSelect).toHaveTextContent("High"));
    });

    it("resolves the default effort to Medium when none is stored", async () => {
      aiSettingsResponse = { ...enabledAISettings };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai",
      );
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      expect(
        await within(providersPanel).findByRole("combobox", { name: "Effort for OpenAI" }),
      ).toHaveTextContent("Medium");
    });

    it("resolves an unsupported stored effort to the model's levels", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        reasoningByProvider: { openai: "xhigh" },
      };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai",
      );
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      // gpt-6.1-sol supports [minimal, low, medium, high]; xhigh falls back to medium.
      expect(
        await within(providersPanel).findByRole("combobox", { name: "Effort for OpenAI" }),
      ).toHaveTextContent("Medium");
    });

    it("hides the effort select for native models without effort levels", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        provider: "openai",
        model: "gpt-6-luna",
        modelsByProvider: { openai: "gpt-6-luna" },
      };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai",
      );
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      await within(providersPanel).findByRole("combobox", { name: "Model for OpenAI" });
      expect(
        within(providersPanel).queryByRole("combobox", { name: "Effort for OpenAI" }),
      ).not.toBeInTheDocument();
    });

    it("shows Fast only for models with fast support and persists the toggle", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        modelsByProvider: { openai: "gpt-6.1-sol", anthropic: "claude-sonnet-5-5" },
      };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai" || providerId === "anthropic",
      );
      const user = userEvent.setup();
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      // Base UI computes the switch name from the wrapping label + aria-label,
      // so match by regex (see the "fast mode only when the CLI adapter
      // supports it" test above for the same caveat).
      const fastSwitch = await within(providersPanel).findByRole("switch", {
        name: /fast mode for openai/i,
      });
      expect(fastSwitch).not.toBeChecked();
      // Claude Sonnet 5.5 has no fast tier: no switch, but effort shows.
      expect(
        within(providersPanel).queryByRole("switch", { name: /anthropic/i }),
      ).not.toBeInTheDocument();
      expect(
        within(providersPanel).getByRole("combobox", { name: "Effort for Anthropic" }),
      ).toHaveTextContent("Medium");

      await user.click(fastSwitch);

      expect(invoke).toHaveBeenCalledWith("update_native_ai_fast_mode", {
        provider: "openai",
        enabled: true,
      });
      await waitFor(() => expect(fastSwitch).toBeChecked());
    });

    it("turns Fast off locally when the backend reports it unavailable", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        fastModeByProvider: { openai: true },
      };
      vi.mocked(hasApiKey).mockImplementation(
        async (providerId: string) => providerId === "openai",
      );
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();

      const fastSwitch = await within(providersPanel).findByRole("switch", {
        name: /fast mode for openai/i,
      });
      expect(fastSwitch).toBeChecked();

      emitEvent("ai-fast-mode-unavailable", { provider: "openai", model: "gpt-6.1-sol" });

      await waitFor(() => expect(fastSwitch).not.toBeChecked());
    });

    it("keeps selected-model effort and Fast visible when search matches another model", async () => {
      aiSettingsResponse = {
        ...enabledAISettings,
        reasoningByProvider: { openai: "high" },
        fastModeByProvider: { openai: true },
      };
      vi.mocked(hasApiKey).mockImplementation(async (providerId: string) => providerId === "openai");
      const user = userEvent.setup();
      renderWithProviders();
      const providersPanel = await getProviderSetupPanel();
      await within(providersPanel).findByRole("combobox", { name: "Effort for OpenAI" });

      await user.type(
        within(providersPanel).getByLabelText("Search cloud providers and models"),
        "gpt-6-luna",
      );

      expect(
        within(providersPanel).getByRole("combobox", { name: "Effort for OpenAI" }),
      ).toHaveTextContent("High");
      expect(
        within(providersPanel).getByRole("switch", { name: /fast mode for openai/i }),
      ).toBeChecked();
      await user.click(within(providersPanel).getByRole("combobox", { name: "Model for OpenAI" }));
      expect(await screen.findByRole("option", { name: /gpt-6 luna/i })).toBeInTheDocument();
      expect(screen.queryByRole("option", { name: /gpt-6.1 sol/i })).not.toBeInTheDocument();
    });
  });
});
