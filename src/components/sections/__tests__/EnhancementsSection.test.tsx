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
import {
  baseAISettings,
  baseAppSettings,
  enabledAISettings,
  localAgentProviderIds,
  providerListResponse,
  readyLocalLight,
} from "./enhancementsSectionFixtures";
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

vi.mock("@/hooks/useProviderModels", () => {
  // Production memoizes these methods, so their identity is stable across
  // renders; the Polish settings load effect depends on that. Recreate the
  // same stability here or every state update would restart the load.
  const stable = {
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
  };
  return { useAllProviderModels: () => stable };
});

let aiSettingsResponse: typeof baseAISettings = baseAISettings;
let aiSettingsHandler: (() => Promise<typeof aiSettingsResponse>) | undefined;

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

async function addCorrection(user: ReturnType<typeof userEvent.setup>, from: string) {
  await user.click(await screen.findByRole("button", { name: /add rule/i }));
  fireEvent.change(screen.getByLabelText("From"), { target: { value: from } });
  fireEvent.change(screen.getByLabelText("To"), { target: { value: "replacement" } });
  await user.click(screen.getByRole("button", { name: "Save" }));
}

async function getProviderSetupPanel() {
  if (!screen.queryByRole("dialog")) {
    // Which entry exists depends on the async settings load: the active
    // surface's Change button when connected, the empty state's one way in
    // otherwise. Wait for whichever the loaded surface offers.
    const entry = await screen.findByRole("button", {
      name: /Choose provider and model|Connect AI/,
    });
    fireEvent.click(entry);
  }
  return await screen.findByRole("dialog");
}

/** The active surface only renders once a provider or Local Light is connected. */
function configureOpenAI(enabled = false) {
  aiSettingsResponse = { ...enabledAISettings, enabled };
  vi.mocked(hasApiKey).mockImplementation(async (providerId: string) => providerId === "openai");
}

/** Local Light installed, enabled and ready; everything else answers as usual. */
function withReadyLocalLight() {
  const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
    | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
    | undefined;
  (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
    cmd === "get_local_light_status" ? Promise.resolve(readyLocalLight) : original?.(cmd, args),
  );
}

async function expandDisclosure(user: ReturnType<typeof userEvent.setup>, name: string) {
  const trigger = await screen.findByRole("button", { name: new RegExp(name, "i") });
  if (trigger.getAttribute("aria-expanded") !== "true") {
    await user.click(trigger);
  }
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

      // Nothing is connected, so Polish cannot be on: one calm empty state, one master toggle.
      const master = await screen.findByRole("switch", { name: "Polish" });
      await waitFor(() => expect(master).toBeEnabled());
      expect(master).not.toBeChecked();
      expect(screen.getByRole("button", { name: "Connect AI" })).toBeInTheDocument();
      expect(invoke).not.toHaveBeenCalledWith(
        "save_settings",
        expect.objectContaining({ settings: expect.objectContaining({ builtin_polish_enabled: false }) }),
      );
    });


  });

  it("renders cloud providers in the provider setup tabs", async () => {
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    expect(within(providersPanel).getByRole("tab", { name: "AI account" })).toHaveAttribute(
      "data-active",
    );
    expect(within(providersPanel).getByRole("tab", { name: "App on this computer" })).toBeInTheDocument();
    expect(within(providersPanel).getByRole("heading", { name: "OpenAI" })).toBeInTheDocument();
    expect(
      within(providersPanel).getByRole("heading", { name: "Google Gemini" }),
    ).toBeInTheDocument();
    expect(within(providersPanel).getByRole("heading", { name: "Anthropic" })).toBeInTheDocument();
    expect(
      within(providersPanel).getByLabelText("Search AI accounts and models"),
    ).toBeInTheDocument();
  });

  it("does not restart local-agent probes on rerender or ai-ready events", async () => {
    const user = userEvent.setup();
    const view = renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
      within(providersPanel).getByLabelText("Search AI accounts and models"),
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

    // Choosing a model saves it; only Use makes the provider active.
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("get_ai_settings_for_provider", {
        provider: "openai",
        rememberModel: "gpt-6-luna",
      }),
    );
    expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());

    await user.click(within(providersPanel).getByRole("button", { name: "Use OpenAI" }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: false,
        provider: "openai",
        model: "gpt-6-luna",
      });
    });
  });

  it("organizes Polish controls into task-led sections", async () => {
    configureOpenAI();
    renderWithProviders();

    expect(await screen.findByRole("group", { name: "Provider" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Choose provider and model" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Dictionary" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Corrections" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Snippets" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Modes" })).not.toBeInTheDocument();

    expect(await screen.findByRole("group", { name: "Style" })).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: /^Final language/ })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "App rules" })).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("list_ai_providers");
  });

  it("keeps the style picker segmented control on the active surface without an Off choice", async () => {
    configureOpenAI();
    renderWithProviders();

    const styles = await screen.findByRole("group", { name: "Style" });
    for (const mode of ["Clean", "Writing", "Notes", "Message", "Code"]) {
      expect(within(styles).getByRole("button", { name: mode })).toBeInTheDocument();
    }
    expect(within(styles).queryByRole("button", { name: "Off" })).not.toBeInTheDocument();
    // One on/off truth: the master toggle in the header, never a style.
    expect(screen.getByRole("switch", { name: "Polish" })).toBeInTheDocument();
  });

  it("changes the default style and its illustrative result", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: true };
    enhancementOptionsResponse = { preset: "CleanDictation" };
    vi.mocked(hasApiKey).mockImplementation(async (providerId: string) => providerId === "openai");
    const user = userEvent.setup();
    renderWithProviders();
    await waitFor(() => expect(screen.getByRole("button", { name: "Writing" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Writing" }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_enhancement_options", { options: { preset: "Writing" } });
      expect(screen.getByText("“We should launch next week.”")).toBeInTheDocument();
    });
    expect(screen.getByText("“we should maybe launch next week”")).toBeInTheDocument();
  });

  it("puts the master toggle first, followed by provider, style, language, app rules and collapsed disclosures", async () => {
    configureOpenAI();
    renderWithProviders();

    const master = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(master).toBeEnabled());
    const headings = screen.getAllByRole("heading").map((heading) => heading.textContent);
    for (const ordered of ["Polish", "Polish with", "Style", "Final language", "App rules"]) {
      expect(headings).toContain(ordered);
    }
    expect(headings.indexOf("Polish")).toBeLessThan(headings.indexOf("Polish with"));
    expect(headings.indexOf("Polish with")).toBeLessThan(headings.indexOf("Style"));
    expect(headings.indexOf("Style")).toBeLessThan(headings.indexOf("Final language"));
    expect(headings.indexOf("Final language")).toBeLessThan(headings.indexOf("App rules"));
    expect(screen.getAllByRole("button", { name: "Choose provider and model" })).toHaveLength(1);

    // Advanced and offline tools start collapsed: the default viewport stays calm.
    const moreOptions = screen.getByRole("button", { name: /More options/i });
    const offlineTools = screen.getByRole("button", { name: /Offline dictation tools/i });
    expect(moreOptions).toHaveAttribute("aria-expanded", "false");
    expect(offlineTools).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("switch", { name: "Use nearby text" })).not.toBeInTheDocument();
  });

  it("opens Connect AI without saving anything when the master toggle is flipped on unconfigured", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    const master = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(master).toBeEnabled());
    await user.click(master);

    expect(await screen.findByRole("tab", { name: "AI account" })).toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
  });

  it("enables only Clean for a verified Local Light install when no provider is selected", async () => {
    withReadyLocalLight();
    const user = userEvent.setup();
    renderWithProviders();

    // Local Light is connected, so the active surface renders even without an AI provider.
    const master = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(master).toBeEnabled());
    await user.click(master);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_enhancement_options", { options: { preset: "CleanDictation" } });
    });

    const styles = screen.getByRole("group", { name: "Style" });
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
    withReadyLocalLight();
    enhancementOptionsResponse = { preset: "CleanDictation" };
    renderWithProviders();

    const provider = await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => expect(provider).toHaveTextContent("Custom (OpenAI-compatible)"));
    const styles = screen.getByRole("group", { name: "Style" });
    await waitFor(() =>
      expect(within(styles).getByRole("button", { name: "Writing" })).toBeEnabled(),
    );
    expect(within(styles).getByRole("button", { name: "Notes" })).toBeEnabled();
  });

  it("does not treat Local Light as available when a local agent is selected", async () => {
    aiSettingsResponse = {
      ...baseAISettings,
      provider: "claude-code",
      modelsByProvider: { "claude-code": "" },
    };
    agentCliProbeResponse = { state: "missing" };
    withReadyLocalLight();
    renderWithProviders();

    const provider = await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => expect(provider).toHaveTextContent("Claude Code"));
    expect(provider).not.toHaveTextContent("Local Light");
    // The agent is not installed in this probe, so no style can run yet.
    const styles = screen.getByRole("group", { name: "Style" });
    expect(within(styles).getByRole("button", { name: "Clean" })).toBeDisabled();
  });

  it("keeps both offline command references collapsed and saves their switches independently", async () => {
    configureOpenAI();
    const user = userEvent.setup();
    renderWithProviders();

    await expandDisclosure(user, "Offline dictation tools");
    const offline = within(screen.getByRole("button", { name: /Offline dictation tools/i }).closest("div")!.parentElement! as HTMLElement);
    const punctuation = offline.getByRole("switch", { name: "Spoken punctuation" });
    expect(offline.queryByRole("table")).not.toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("get_spoken_punctuation_commands");

    // Voice commands & editing has one switch, in Recording.
    expect(offline.queryByRole("switch", { name: /Voice commands/ })).not.toBeInTheDocument();

    const punctuationReference = offline.getByRole("button", { name: "Show commands" });
    await user.click(punctuationReference);
    expect(await offline.findByRole("cell", { name: "comma" })).toBeInTheDocument();
    await user.click(punctuationReference);
    expect(offline.queryByRole("table")).not.toBeInTheDocument();

    await user.click(punctuation);
    await waitFor(() => expect(punctuation).toBeChecked());
    expect(useWritingSettings.getState().settings).toMatchObject({
      spoken_punctuation: true,
    });
  });

  it("shows one calm empty state with a single Connect AI entry when Polish is unconfigured", async () => {
    renderWithProviders();

    // No walls of disabled controls: one explanation card, one way forward.
    expect(await screen.findByRole("button", { name: "Connect AI" })).toBeInTheDocument();
    expect(screen.getByText("Polish turns rough dictation into clean text.")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Style" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Offline dictation tools/i })).toHaveAttribute("aria-expanded", "false");

    const providersPanel = await getProviderSetupPanel();
    expect(
      within(providersPanel).getByText(
        "Connect an AI account or use an app already on this Mac.",
      ),
    ).toBeInTheDocument();
    expect(within(providersPanel).getByRole("tab", { name: "AI account" })).toBeInTheDocument();
    expect(within(providersPanel).getByRole("tab", { name: "App on this computer" })).toBeInTheDocument();
    expect(
      within(providersPanel).getByRole("heading", {
        name: "Connect AI",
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
    const providerRow = screen.getByRole("group", { name: "Provider" });
    // The summary text arrives after the async settings load — wait for it
    // instead of asserting once (this raced under full-suite load).
    await waitFor(() => {
      expect(providerRow).toHaveTextContent("OpenAI");
      expect(providerRow).toHaveTextContent("GPT-6.1 Sol");
    }, { timeout: 3000 });
    expect(providerRow).toHaveTextContent("AI account");
    expect(launcher).toHaveTextContent("Change");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await user.click(launcher);
    const providersPanel = await screen.findByRole("dialog");
    expect(within(providersPanel).getByRole("tab", { name: "AI account" })).toBeInTheDocument();

    await user.click(within(providersPanel).getByRole("button", { name: /close/i }));
    // Closing may already unmount the dialog; assert the user-visible result.
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(providerRow).toHaveTextContent("GPT-6.1 Sol");
    await user.click(launcher);
    const reopenedPanel = await screen.findByRole("dialog");
    expect(within(reopenedPanel).getByRole("combobox", { name: "Model for OpenAI" })).toHaveValue(
      "GPT-6.1 Sol",
    );
  });

  it("does not expand then collapse while configured settings load", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    const settingsResolvers: Array<(settings: typeof aiSettingsResponse) => void> = [];
    aiSettingsHandler = () =>
      new Promise((resolve) => {
        settingsResolvers.push(resolve);
      });

    renderWithProviders();

    // While settings load there is no flash of the empty state or the provider row.
    expect(screen.queryByRole("button", { name: "Connect AI" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Provider" })).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    await waitFor(() => expect(settingsResolvers.length).toBeGreaterThan(0));
    for (const resolve of settingsResolvers) resolve(aiSettingsResponse);

    await waitFor(() => {
      expect(screen.getByRole("group", { name: "Provider" })).toHaveTextContent("GPT-6.1 Sol");
    });
    expect(screen.queryByRole("button", { name: "Connect AI" })).not.toBeInTheDocument();
  });

  it("keeps a refreshed local agent inactive until the user selects it", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    aiSettingsResponse = {
      ...baseAISettings,
      modelsByProvider: {},
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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
        model: "fable",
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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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
      await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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

    enhancementOptionsResponse = { preset: "CleanDictation" };
    renderWithProviders();

    await waitFor(() => {
      const polishSwitch = screen.getByRole("switch", { name: "Polish" });
      const providerRow = screen.getByRole("group", { name: "Provider" });
      expect(polishSwitch).toBeChecked();
      expect(polishSwitch).toBeEnabled();
      expect(providerRow).toHaveTextContent("Anthropic");
      expect(providerRow).toHaveTextContent("Claude Sonnet 5.5");
      expect(providerRow).toHaveTextContent("AI account");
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
      const polishSwitch = screen.getByRole("switch", { name: "Polish" });
      expect(polishSwitch).toBeEnabled();
    });
  });

  it("shows the connected status line when Polish is configured but off", async () => {
    aiSettingsResponse = { ...enabledAISettings, enabled: false };
    (hasApiKey as ReturnType<typeof vi.fn>).mockImplementation(
      async (providerId: string) => providerId === "openai",
    );

    renderWithProviders();

    await waitFor(() => {
      const providerRow = screen.getByRole("group", { name: "Provider" });
      expect(providerRow).toHaveTextContent("OpenAI");
      expect(providerRow).toHaveTextContent("GPT-6.1 Sol");
      expect(providerRow).toHaveTextContent("AI account");
      // Configured but off is not the empty state.
      expect(screen.queryByRole("button", { name: "Connect AI" })).not.toBeInTheDocument();
    });
    expect(screen.queryByRole("region", { name: "Corrections" })).not.toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Polish" })).not.toBeChecked();

    const providersPanel = await getProviderSetupPanel();
    expect(
      within(providersPanel).getByRole("heading", {
        name: "Connect AI",
      }),
    ).toBeInTheDocument();
  });

  it("keeps the simple Polish surface free of paywall or locked cues", async () => {
    const { container } = renderWithProviders();

    expect(await screen.findByRole("button", { name: "Connect AI" })).toBeInTheDocument();
    expect(screen.getByText(/Connect an AI account or use an app already on this computer/i)).toBeInTheDocument();
    expect(container.querySelector(".lucide-lock")).toBeNull();
    expect(screen.queryByText(/premium|paywall|locked/i)).not.toBeInTheDocument();
  });

  it("shows Same as I speak without overwriting the saved language while Polish is off", async () => {
    configureOpenAI(false);
    const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
      | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
      | undefined;
    (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      cmd === "get_settings"
        ? Promise.resolve({ ...baseAppSettings, final_text_language: "fr", transcription_task: "transcribe" })
        : original?.(cmd, args),
    );
    renderWithProviders();

    const language = await screen.findByRole("combobox", { name: /^Final language/ });
    await waitFor(() => expect(language).toHaveTextContent("Same as I speak"));
    expect(language).toBeDisabled();
    // The saved choice is left untouched for when Polish comes back on.
    expect(invoke).not.toHaveBeenCalledWith(
      "save_settings",
      expect.objectContaining({ settings: expect.objectContaining({ final_text_language: "same_as_transcript" }) }),
    );
  });

  it("keeps the chosen style and final language when Polish is turned off", async () => {
    configureOpenAI(true);
    enhancementOptionsResponse = { preset: "Writing" };
    const original = (invoke as ReturnType<typeof vi.fn>).getMockImplementation() as
      | ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>)
      | undefined;
    (invoke as ReturnType<typeof vi.fn>).mockImplementation((cmd: string, args?: Record<string, unknown>) =>
      cmd === "get_settings"
        ? Promise.resolve({ ...baseAppSettings, final_text_language: "fr" })
        : original?.(cmd, args),
    );
    const user = userEvent.setup();
    renderWithProviders();

    const aiToggle = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(aiToggle).toBeChecked());
    await user.click(aiToggle);
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Polish off"));

    expect(aiToggle).not.toBeChecked();
    const styles = screen.getByRole("group", { name: "Style" });
    expect(within(styles).getByRole("button", { name: "Writing" })).toHaveAttribute("aria-pressed", "true");
    expect(invoke).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
  });

  it("shows the saved style after a restart with Polish off", async () => {
    configureOpenAI(false);
    aiSettingsResponse = { ...aiSettingsResponse, savedStyle: "Message" } as typeof aiSettingsResponse;
    renderWithProviders();
    const styles = await screen.findByRole("group", { name: "Style" });
    expect(within(styles).getByRole("button", { name: "Message" })).toHaveAttribute("aria-pressed", "true");
  });

  it("saves a second provider's key without touching the one in use, and offers to use it", async () => {
    configureOpenAI(true);
    enhancementOptionsResponse = { preset: "CleanDictation" };
    const user = userEvent.setup();
    renderWithProviders();
    const aiToggle = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(aiToggle).toBeChecked());

    const panel = await getProviderSetupPanel();
    await user.click(within(panel).getByRole("button", { name: "Add Google Gemini API key" }));
    await user.type(await screen.findByLabelText("API Key"), "gemini-key");
    await user.click(screen.getByRole("button", { name: "Save API Key" }));
    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("API key saved", expect.anything()));
    await act(async () => {
      await eventListeners.get("api-key-saved")?.({ payload: { provider: "gemini" } });
    });

    expect(invoke).not.toHaveBeenCalledWith("update_ai_settings", expect.anything());
    expect(screen.getByRole("switch", { name: "Polish", hidden: true })).toBeChecked();
    expect(screen.getByRole("group", { name: "Provider", hidden: true })).toHaveTextContent("OpenAI");

    const options = vi.mocked(toast.success).mock.calls.find(([message]) => message === "API key saved")?.[1];
    const action = options?.action as { label: string; onClick: () => void };
    expect(action.label).toBe("Use this provider");
    act(() => action.onClick());
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_ai_settings", {
        enabled: true,
        provider: "gemini",
        model: "gemini-3.8-flash",
      }),
    );
  });

  it("keeps a rejected key in the field and says why there", async () => {
    vi.mocked(saveApiKey).mockRejectedValueOnce(new Error("This key was rejected"));
    const user = userEvent.setup();
    renderWithProviders();
    const panel = await getProviderSetupPanel();
    await user.click(within(panel).getByRole("button", { name: "Add OpenAI API key" }));
    await user.type(await screen.findByLabelText("API Key"), "bad-key");
    await user.click(screen.getByRole("button", { name: "Save API Key" }));

    expect(await screen.findByText("This key was rejected")).toBeInTheDocument();
    expect(screen.getByLabelText("API Key")).toHaveValue("bad-key");
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("loads only the active provider's models until the provider dialog opens", async () => {
    configureOpenAI(true);
    modelDiscovery.hiddenProviders = new Set(Object.keys(providerModels));
    renderWithProviders();
    await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => expect(modelDiscovery.fetchModels).toHaveBeenCalled());
    expect(modelDiscovery.fetchModels.mock.calls.map(([id]) => id)).toEqual(["openai"]);

    await getProviderSetupPanel();
    await waitFor(() =>
      expect(new Set(modelDiscovery.fetchModels.mock.calls.map(([id]) => id))).toEqual(
        new Set(["openai", "gemini", "anthropic", "groq"]),
      ),
    );
  });

  it("does not resubscribe its events when the active provider changes", async () => {
    configureOpenAI(true);
    renderWithProviders();
    await screen.findByRole("group", { name: "Provider" });
    const events = ["ai-ready", "api-key-saved", "api-key-removed", "ai-enabled-changed"];
    const before = events.map((event) => eventListeners.get(event));
    expect(before.every(Boolean)).toBe(true);
    aiSettingsResponse = { ...enabledAISettings, provider: "gemini", model: "gemini-3.8-flash" };
    await act(async () => {
      await eventListeners.get("ai-ready")?.({ payload: undefined });
    });
    expect(events.map((event) => eventListeners.get(event))).toEqual(before);
  });

  it("puts nearby text on the main surface while Polish can send it", async () => {
    configureOpenAI(true);
    enhancementOptionsResponse = { preset: "CleanDictation" };
    renderWithProviders();
    expect(await screen.findByRole("switch", { name: "Use nearby text" })).toBeVisible();
    expect(screen.getByRole("button", { name: /more options/i })).toHaveAttribute("aria-expanded", "false");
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

    const aiToggle = await screen.findByRole("switch", { name: "Polish" });
    await waitFor(() => expect(aiToggle).toBeEnabled());
    enhancementOptionsResponse = { preset };
    await user.click(aiToggle);

    const styles = await screen.findByRole("group", { name: "Style" });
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
      expect(invoke).toHaveBeenCalledWith("save_custom_ai_provider_config", {
        baseUrl: "https://api.openai.com/v1",
        model: "local-model",
        apiKey: "",
        enabled: false,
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

    const language = await screen.findByRole("combobox", { name: /^Final language/ });
    await waitFor(() => expect(language).toBeEnabled());
    await user.click(language);
    await user.click(await screen.findByRole("option", { name: "English" }));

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

    // Nearby text is at rest inside More options until the user asks for it.
    expect(screen.queryByRole("switch", { name: "Use nearby text" })).not.toBeInTheDocument();
    await expandDisclosure(user, "More options");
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

  it("does not render a context_policy control after the app-hint removal", async () => {
    configureOpenAI();
    renderWithProviders();

    expect(await screen.findByRole("group", { name: "Provider" })).toBeInTheDocument();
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
    fireEvent.change(screen.getByLabelText("From"), { target: { value: "new phrase" } });
    fireEvent.change(screen.getByLabelText("To"), { target: { value: "new text" } });
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
      settings: expect.objectContaining({ replacements: [
        ...loadedWritingSettings.replacements,
        expect.objectContaining({ from: "new phrase", to: "new text", enabled: true }),
      ] }),
    }));
  });

  it("adds an app rule and persists writing settings", async () => {
    configureOpenAI();
    const user = userEvent.setup();
    renderWithProviders();

    const addRule = await screen.findByRole("button", { name: "Add app rule" });
    await waitFor(() => expect(addRule).toBeEnabled());
    await user.click(addRule);

    const appInput = await screen.findByRole("combobox", { name: "App or website 1" });
    await user.type(appInput, "Slack");
    await user.keyboard("{Enter}");

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
        settings: expect.objectContaining({
          app_formatting_rules: [
            expect.objectContaining({
              app_name: "Slack",
              preset: "CleanDictation",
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
      expect(screen.getByRole("button", { name: "Delete second" })).toBeInTheDocument();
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

  it("documents how provider, style and language shape the result in the guide", async () => {
    const user = userEvent.setup();
    renderWithProviders();

    await user.click(await screen.findByRole("button", { name: /how polish works/i }));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("heading", { name: "How Polish works" })).toBeInTheDocument();
    expect(within(dialog).getByText(/chooses the AI account or app on this computer/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/how much Polish reshapes your words/i)).toBeInTheDocument();
  });

  it("uses a searchable model dialog and supported effort levels for Claude CLI", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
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
    const restoredRow = await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => {
      expect(restoredRow).toHaveTextContent("Claude Code");
      expect(restoredRow).toHaveTextContent("Sonnet");
    });

    const restoredPanel = await getProviderSetupPanel();
    await user.click(within(restoredPanel).getByRole("tab", { name: "App on this computer" }));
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

    const providerRow = await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => {
      expect(providerRow).toHaveTextContent("Claude Code");
      expect(providerRow).toHaveTextContent("Legacy Model");
      expect(providerRow).toHaveTextContent("Effort low");
    });
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
    const providerRow = await screen.findByRole("group", { name: "Provider" });
    await waitFor(() => {
      expect(providerRow).toHaveTextContent("GPT-6.1 Sol");
      expect(providerRow).toHaveTextContent("Thinking off");
    });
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

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
    const piModel = await within(providersPanel).findByRole("button", {
      name: "Model for pi",
    });
    expect(modelDiscovery.fetchModels).not.toHaveBeenCalledWith("pi");

    await user.click(piModel);

    await waitFor(() => {
      expect(modelDiscovery.fetchModels).toHaveBeenCalledWith("pi");
    });
  });

  it("shows discovered Codex models beside its auto-selected model", async () => {
    agentCliProbeResponse = {
      state: "ready",
      reasoningLevels: ["off", "low", "medium"],
    };
    const user = userEvent.setup();
    renderWithProviders();
    const providersPanel = await getProviderSetupPanel();
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));
    await user.click(await within(providersPanel).findByRole("button", { name: "Select Codex" }));

    const codexModel = await within(providersPanel).findByRole("button", {
      name: "Model for Codex",
    });
    expect(codexModel).toHaveTextContent("Opus 5.5");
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
    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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

    await user.click(within(providersPanel).getByRole("tab", { name: "App on this computer" }));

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
    const authCopy = "Polish failed. Your API key was rejected.";

    beforeEach(() => {
      configureOpenAI();
    });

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
      await screen.findByRole("group", { name: "Provider" });

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");

      expect(await screen.findByText(authCopy)).toBeInTheDocument();
      expect(
        screen.getByRole("button", {
          name: "Dismiss Polish error",
        }),
      ).toBeInTheDocument();
    });

    it("shows the failure message for a generic polish error", async () => {
      renderWithProviders();
      await screen.findByRole("group", { name: "Provider" });

      updatePolishError("enhancing-failed", {
        category: "service_unavailable",
        message: "AI service unavailable",
      });

      expect(await screen.findByText("AI service unavailable")).toBeInTheDocument();
    });

    it("dismisses the banner", async () => {
      const user = userEvent.setup();
      renderWithProviders();
      await screen.findByRole("group", { name: "Provider" });

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(await screen.findByText(authCopy)).toBeInTheDocument();

      await user.click(
        screen.getByRole("button", {
          name: "Dismiss Polish error",
        }),
      );

      expect(screen.queryByText(authCopy)).not.toBeInTheDocument();
    });

    it("clears the banner when a polish run completes", async () => {
      renderWithProviders();
      await screen.findByRole("group", { name: "Provider" });

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(await screen.findByText(authCopy)).toBeInTheDocument();

      updatePolishError("enhancing-completed", null);

      await waitFor(() => {
        expect(screen.queryByText(authCopy)).not.toBeInTheDocument();
      });
    });

    it("keeps the banner across remounts (tab switches) until dismissed", async () => {
      const view = renderWithProviders();
      await screen.findByRole("group", { name: "Provider" });

      updatePolishError("ai-enhancement-auth-error", "Please check your AI API key in settings.");
      expect(await screen.findByText(authCopy)).toBeInTheDocument();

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
        within(providersPanel).getByLabelText("Search AI accounts and models"),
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
