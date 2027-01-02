import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ModelsSection } from "../ModelsSection";
import type { AppSettings, ModelInfo } from "@/types";
import type { EngineSwitch, LanguageChoice, PendingLanguage } from "@/lib/engine-switch";
import type { LanguageStatus } from "@/lib/language-status";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn<(cmd: string, args?: Record<string, unknown>) => Promise<unknown>>(),
  updateSettings: vi.fn(() => Promise.resolve()),
  adoptSaved: vi.fn((values: Partial<AppSettings>) => {
    mockSettings = { ...mockSettings, ...values };
  }),
}));

let mockSettings: AppSettings;
let pendingSwitch: EngineSwitch | null;
let undoOutcome: "removed" | "changed" | null;
let languageStatus: LanguageStatus | null;
let pendingLanguage: PendingLanguage | null;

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
vi.mock("@/components/RemoteServerCard", () => ({ RemoteServerCard: () => null }));
vi.mock("../AddServerModal", () => ({ AddServerModal: () => null }));
vi.mock("@/components/LanguageSelection", () => ({
  LanguageSelection: ({ supportedLanguages, onValueChange }: {
    supportedLanguages?: readonly string[];
    onValueChange: (value: string) => void;
  }) => (
    <button data-testid="language-selection" onClick={() => onValueChange("de")}>
      {supportedLanguages === undefined ? "every language" : supportedLanguages.join(",")}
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
  from_language: "en",
  from: { engine: "parakeet", model: v2.name, label: "Parakeet V2" },
  to: { engine: "parakeet", model: v3.name, label: "Parakeet V3" },
  reason: "as_accurate_and_faster",
};

const onDownload = vi.fn();

function section(model: ModelInfo, downloadProgress: Record<string, number> = {}) {
  return (
    <ModelsSection
      models={[[v2.name, v2], [v3.name, v3]]}
      downloadProgress={downloadProgress}
      verifyingModels={new Set<string>()}
      currentModel={model.name}
      onDownload={onDownload}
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

describe("ModelsSection: a language the selected model can't do", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    pendingSwitch = null;
    undoOutcome = null;
    languageStatus = null;
    pendingLanguage = null;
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
          return { status: "saved", language: "de", change: toV3 };
        case "undo_engine_switch":
          if (undoOutcome) return { status: undoOutcome };
          pendingSwitch = null;
          return { status: "restored", change: toV3 };
        case "get_pending_language":
          return pendingLanguage;
        case "switch_when_downloaded":
          return true;
        case "get_language_status":
          return languageStatus;
        case "get_active_stream_capabilities":
          return null;
        case "list_remote_servers":
          return [];
        default:
          return null;
      }
    });
  });

  it("offers every language on an English-only local model, switches for one it can't do, and says so at once", async () => {
    const view = renderOn(v2);
    const picker = await screen.findByTestId("language-selection");
    expect(picker).toHaveTextContent("every language");
    expect(screen.queryByText("English only")).not.toBeInTheDocument();
    expect(screen.getByText("The language you're speaking now.")).toBeInTheDocument();
    // V2's own facts line, delivery first.
    expect(
      screen.getByText((_, element) => element?.tagName === "P" && (element.textContent ?? "").startsWith("Realtime · English · ")),
    ).toBeInTheDocument();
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
    expect(await screen.findByText("Switched to Parakeet V3")).toBeInTheDocument();
  });

  it("says what was switched and why, and Undo puts back the model and the language", async () => {
    pendingSwitch = toV3;
    mockSettings = { ...mockSettings, speech_language: "de" };
    renderOn(v3);
    expect(await screen.findByText("Switched to Parakeet V3")).toBeInTheDocument();
    expect(
      screen.getByText("Parakeet V2 can't transcribe German. Parakeet V3 is as accurate as any model for German, and faster."),
    ).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("undo_engine_switch", undefined));
    expect(mocks.adoptSaved).toHaveBeenCalledWith({
      speech_language: "en",
      current_model: v2.name,
      current_model_engine: "parakeet",
    });
    await waitFor(() => expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument());
  });

  it("keeps a model the user picks while the switch is in flight", async () => {
    let answer: (value: LanguageChoice) => void = () => {};
    mocks.invoke.mockImplementation(async (cmd) => {
      if (cmd === "set_speech_language") return new Promise<LanguageChoice>((resolve) => (answer = resolve));
      return cmd === "list_remote_servers" ? [] : null;
    });
    const view = renderOn(v2);
    await userEvent.click(await screen.findByTestId("language-selection"));
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("set_speech_language", { language: "de" }));
    // Same engine, other model: the pair stays the user's, never their model with the switch's engine.
    mockSettings = { ...mockSettings, current_model: "parakeet-unified-640ms" };
    view.rerender(section(v2));
    answer({ status: "saved", language: "de", change: { ...toV3, to: { engine: "whisper", model: "large-v3", label: "Large v3" } } });
    await waitFor(() => expect(mocks.adoptSaved).toHaveBeenCalledWith({ speech_language: "de" }));
    expect(mockSettings.current_model).toBe("parakeet-unified-640ms");
    expect(mockSettings.current_model_engine).toBe("parakeet");
  });

  it("says why Undo can't go back, until the user has seen it", async () => {
    pendingSwitch = toV3;
    mockSettings = { ...mockSettings, speech_language: "de" };
    undoOutcome = "changed";
    renderOn(v3);
    await userEvent.click(await screen.findByRole("button", { name: "Undo" }));
    expect(await screen.findByText("Couldn't go back to Parakeet V2")).toBeInTheDocument();
    expect(screen.getByText("You picked another model since. Parakeet V3 stays in use.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Got it" }));
    expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument();
  });

  it("drops the notice once another model is selected", async () => {
    pendingSwitch = toV3;
    renderOn(v2);
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("get_engine_switch", undefined));
    expect(screen.queryByTestId("engine-switch-notice")).not.toBeInTheDocument();
  });

  it("offers the router's pick for a language nothing here can do, asks for the switch before downloading, and shows progress", async () => {
    const turbo = { engine: "whisper" as const, model: "large-v3-turbo", label: "Large v3 Turbo" };
    pendingLanguage = { id: 1, language: "ja", from_language: "en", from: toV3.to, download: turbo, downloading: false };
    const view = renderOn(v3);
    expect(await screen.findByText(/^No model on this (Mac|PC) can transcribe Japanese$/)).toBeInTheDocument();
    expect(screen.getByText("Parakeet V3 can't. Large v3 Turbo can.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Download Large v3 Turbo" }));
    await waitFor(() => expect(onDownload).toHaveBeenCalledWith("large-v3-turbo"));
    const asked = mocks.invoke.mock.calls.findIndex(([cmd]) => cmd === "switch_when_downloaded");
    expect(mocks.invoke.mock.calls[asked]).toEqual(["switch_when_downloaded", { engine: "whisper", model: "large-v3-turbo", id: 1 }]);
    // Asked before the download starts, so a fast download can't finish first.
    expect(mocks.invoke.mock.invocationCallOrder[asked]).toBeLessThan(onDownload.mock.invocationCallOrder[0]);
    view.unmount();
    pendingLanguage = { ...pendingLanguage, downloading: true };
    render(section(v3, { "large-v3-turbo": 42 }));
    expect(await screen.findByText("Downloading Large v3 Turbo for Japanese · 42%")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel download" })).toBeEnabled();
  });

  it("installs a recommended TinyASR pack via change_tinyasr_pack instead of download_model", async () => {
    const bnPack = { engine: "tinyasr" as const, model: "bn", label: "TinyASR (bn)" };
    pendingLanguage = {
      id: 4,
      language: "bn",
      from_language: "en",
      from: toV3.to,
      download: bnPack,
      downloading: false,
    };
    renderOn(v3);
    expect(await screen.findByText(/^No model on this (Mac|PC) can transcribe Bengali$/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Download TinyASR (bn)" }));
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("change_tinyasr_pack", { id: "bn", download: true }),
    );
    const asked = mocks.invoke.mock.calls.findIndex(([cmd]) => cmd === "switch_when_downloaded");
    const installed = mocks.invoke.mock.calls.findIndex(([cmd]) => cmd === "change_tinyasr_pack");
    expect(mocks.invoke.mock.calls[asked]).toEqual([
      "switch_when_downloaded",
      { engine: "tinyasr", model: "bn", id: 4 },
    ]);
    expect(asked).toBeLessThan(installed);
    expect(onDownload).not.toHaveBeenCalled();
  });

  it("cancels a TinyASR pack download through cancel_tinyasr_download", async () => {
    const bnPack = { engine: "tinyasr" as const, model: "bn", label: "TinyASR (bn)", packs: ["bn", "en-ru-uk"] };
    pendingLanguage = {
      id: 6,
      language: "bn",
      from_language: "en",
      from: toV3.to,
      download: bnPack,
      downloading: true,
      progress: 40,
    };
    renderOn(v3);
    expect(await screen.findByText(/Downloading TinyASR \(bn\) for Bengali/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Cancel download" }));
    expect(mocks.invoke).toHaveBeenCalledWith("cancel_tinyasr_download", undefined);
  });

  it("says so when Voicetypr has no model here for the language, with nothing to press", async () => {
    mockSettings = { ...mockSettings, speech_language: "ja" };
    languageStatus = {
      resolution: { status: "unsupported", requested: "ja", used: "en" },
      alternative: null,
      supported: ["en", "de"],
      source_label: "Parakeet V3",
      download: null,
      no_local_model: true,
    };
    renderOn(v3);
    const notice = await screen.findByTestId("language-notice");
    expect(notice).toHaveTextContent("Voicetypr has no recommended model for Japanese on this Mac.");
    expect(within(notice).queryByRole("button")).not.toBeInTheDocument();
  });
});
