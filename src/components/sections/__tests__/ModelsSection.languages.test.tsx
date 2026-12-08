import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { AppSettings, ModelInfo } from "@/types";
import type { EngineSwitch } from "@/lib/engine-switch";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn<(cmd: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  updateSettings: vi.fn(() => Promise.resolve()),
  adoptSaved: vi.fn((values: Partial<AppSettings>) => {
    mockSettings = { ...mockSettings, ...values };
  }),
}));

let mockSettings: AppSettings;
let pendingSwitch: EngineSwitch | null;
let undoError: string | null;

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: Record<string, unknown>) => mocks.invoke(cmd, args),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(vi.fn()) }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mockSettings,
    updateSettings: mocks.updateSettings,
    refreshSettings: vi.fn(() => Promise.resolve()),
    inSaveQueue: <T,>(work: () => Promise<T>) => work(),
    adoptSaved: mocks.adoptSaved,
  }),
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.mock("@/components/ApiKeyModal", () => ({ ApiKeyModal: () => null }));
vi.mock("@/components/ModelCard", () => ({ ModelCard: ({ name }: { name: string }) => <div>{name}</div> }));
vi.mock("@/components/RemoteServerCard", () => ({ RemoteServerCard: () => null }));
vi.mock("../AddServerModal", () => ({ AddServerModal: () => null }));
vi.mock("@/components/LanguageSelection", () => ({
  LanguageSelection: ({ supportedLanguages, onValueChange }: {
    supportedLanguages?: readonly string[];
    onValueChange: (value: string) => void;
  }) => (
    <button data-testid="language-selection" onClick={() => onValueChange("de")}>
      {supportedLanguages?.join(",")}
    </button>
  ),
}));

const v2: ModelInfo = {
  name: "parakeet-tdt-0.6b-v2",
  display_name: "Parakeet V2",
  engine: "parakeet",
  kind: "local",
  recommended: false,
  downloaded: true,
  requires_setup: false,
  speed_score: 10,
  accuracy_score: 9,
  size: 600,
  url: "",
  sha256: "",
  supported_languages: ["en"],
};
const v3: ModelInfo = { ...v2, name: "parakeet-tdt-0.6b-v3", display_name: "Parakeet V3", supported_languages: ["en", "de"] };

const toV3: EngineSwitch = {
  language: "de",
  from: { engine: "parakeet", model: v2.name, label: "Parakeet V2" },
  to: { engine: "parakeet", model: v3.name, label: "Parakeet V3" },
  reason: "as_accurate_and_faster",
};

function section(model: ModelInfo) {
  return (
    <ModelsSection
      models={[[v2.name, v2], [v3.name, v3]]}
      downloadProgress={{}}
      verifyingModels={new Set<string>()}
      currentModel={model.name}
      onDownload={vi.fn()}
      onDelete={vi.fn()}
      onCancelDownload={vi.fn()}
      onSelect={vi.fn()}
      refreshModels={vi.fn(() => Promise.resolve())}
    />
  );
}

function renderOn(model: ModelInfo) {
  mockSettings = { ...mockSettings, current_model: model.name, current_model_engine: "parakeet" };
  return render(section(model));
}

describe("ModelsSection: the languages you speak", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingSwitch = null;
    undoError = null;
    mockSettings = {
      hotkey: "CommandOrControl+Shift+Space",
      current_model: v2.name,
      current_model_engine: "parakeet",
      speech_language: "en",
      spoken_languages: ["en", "de"],
      theme: "system",
      transcription_mode: "regular",
    } as AppSettings;
    mocks.invoke.mockImplementation(async (cmd) => {
      switch (cmd) {
        case "get_engine_switch":
          return pendingSwitch;
        case "set_speech_language":
          pendingSwitch = toV3;
          return toV3;
        case "undo_engine_switch":
          if (undoError) throw undoError;
          pendingSwitch = null;
          return toV3;
        case "get_language_status":
          return null;
        case "get_active_stream_capabilities":
          return null;
        case "list_remote_servers":
          return [];
        default:
          return null;
      }
    });
  });

  it("offers a language you speak that this model can't do, switches, and says so at once", async () => {
    const view = renderOn(v2);
    const picker = await screen.findByTestId("language-selection");
    expect(picker).toHaveTextContent("en,de");
    await userEvent.click(picker);
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("set_speech_language", { language: "de" }));
    expect(mocks.updateSettings).not.toHaveBeenCalledWith({ speech_language: "de" });
    expect(mocks.adoptSaved).toHaveBeenCalledWith({
      speech_language: "de",
      current_model: v3.name,
      current_model_engine: "parakeet",
    });
    // No engine-switched event arrives in this test: the command's own answer is enough.
    view.rerender(section(v3));
    expect(await screen.findByText("Switched to Parakeet V3 for German")).toBeInTheDocument();
  });

  it("says what was switched and why, and undoes it", async () => {
    pendingSwitch = toV3;
    renderOn(v3);
    expect(await screen.findByText("Switched to Parakeet V3 for German")).toBeInTheDocument();
    expect(
      screen.getByText("Parakeet V2 can't transcribe German. It is as accurate as the others for German, and faster."),
    ).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("undo_engine_switch", undefined));
    expect(mocks.adoptSaved).toHaveBeenCalledWith({ current_model: v2.name, current_model_engine: "parakeet" });
    await waitFor(() => expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument());
  });

  it("keeps a model the user picks while the switch is in flight", async () => {
    let answer: (value: EngineSwitch) => void = () => {};
    mocks.invoke.mockImplementation(async (cmd) => {
      if (cmd === "set_speech_language") return new Promise<EngineSwitch>((resolve) => (answer = resolve));
      return cmd === "list_remote_servers" ? [] : null;
    });
    const view = renderOn(v2);
    await userEvent.click(await screen.findByTestId("language-selection"));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("set_speech_language", { language: "de" }));
    // Same engine, other model: the pair stays the user's, never their model with the switch's engine.
    mockSettings = { ...mockSettings, current_model: "parakeet-unified-640ms" };
    view.rerender(section(v2));
    answer({ ...toV3, to: { engine: "whisper", model: "large-v3", label: "Large v3" } });
    await waitFor(() => expect(mocks.adoptSaved).toHaveBeenCalledWith({ speech_language: "de" }));
    expect(mockSettings.current_model).toBe("parakeet-unified-640ms");
    expect(mockSettings.current_model_engine).toBe("parakeet");
  });

  it("says why Undo can't go back, until the user has seen it", async () => {
    pendingSwitch = toV3;
    undoError = "Parakeet V2 is no longer downloaded. Download it in the list to go back.";
    renderOn(v3);
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Couldn't go back")).toBeInTheDocument();
    expect(screen.getByText(undoError)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Got it" }));
    expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument();
  });

  it("drops the notice once another model is selected", async () => {
    pendingSwitch = toV3;
    renderOn(v2);
    await screen.findByTestId("model-options");
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("get_engine_switch", undefined));
    expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument();
  });
});
