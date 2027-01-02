import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cloudCapabilityLabel } from "./cloudCapabilities";
import { ModelOptions } from "./ModelOptions";
import { RealtimeWordsRow } from "./RealtimeWordsRow";

const mocks = vi.hoisted(() => ({
  updateSettings: vi.fn(),
  invoke: vi.fn(),
  settings: {} as Record<string, unknown>,
  polishOn: false,
  listeners: new Map<string, (() => void)[]>(),
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mocks.settings,
    updateSettings: mocks.updateSettings,
    refreshSettings: vi.fn(),
  }),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (event: string, handler: () => void) =>
    mocks.listeners.set(event, [...(mocks.listeners.get(event) ?? []), handler]),
}));

const renderOptions = (engine: "gemini" | "openai", activeLanguage = "en") =>
  render(
    <ModelOptions
      engine={engine}
      modelName={engine}
      activeLanguage={activeLanguage}
      isEnglishOnlyModel={false}
    />,
  );

const choice = (name: string) => screen.getByRole("button", { name });

describe("Gemini cleanup option", () => {
  beforeEach(() => {
    mocks.settings = {};
    mocks.polishOn = false;
    mocks.updateSettings.mockReset().mockResolvedValue(undefined);
    mocks.invoke.mockReset().mockImplementation(async (command: unknown) =>
      command === "get_ai_settings" ? { enabled: mocks.polishOn } : null,
    );
  });

  it("offers one selector instead of two competing switches", () => {
    renderOptions("gemini");
    expect(choice("Voicetypr cleanup")).toHaveAttribute("aria-pressed", "true");
    expect(choice("Off")).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByRole("switch", { name: "Remove filler words" })).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Gemini cleanup" })).not.toBeInTheDocument();
  });

  it.each([
    [{}, "Off", { transcript_remove_fillers: false, gemini_native_cleanup: false }],
    [
      { transcript_remove_fillers: false },
      "Voicetypr cleanup",
      { transcript_remove_fillers: true, gemini_native_cleanup: false },
    ],
    [{}, "Gemini cleanup", { gemini_native_cleanup: true }],
  ])("from %o, choosing %s saves its settings", async (settings, name, patch) => {
    mocks.settings = settings;
    renderOptions("gemini");
    await userEvent.click(choice(name));
    expect(mocks.updateSettings).toHaveBeenCalledWith(patch);
  });

  it("keeps the single Gemini switch outside English", async () => {
    renderOptions("gemini", "de");
    const toggle = screen.getByRole("switch", { name: "Gemini cleanup" });
    expect(screen.queryByRole("button", { name: "Voicetypr cleanup" })).not.toBeInTheDocument();
    await userEvent.click(toggle);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ gemini_native_cleanup: true });
  });

  it("drops Gemini cleanup when the backend says the model has none", async () => {
    mocks.invoke.mockImplementation(async (command: unknown) =>
      command === "resolve_provider_capability" ? { native_cleanup: false } : null,
    );
    renderOptions("gemini");
    expect(
      await screen.findByRole("switch", { name: "Remove filler words" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Gemini cleanup" })).not.toBeInTheDocument();
    expect(mocks.invoke).toHaveBeenCalledWith("resolve_provider_capability", {
      engine: "gemini",
      model: "gemini",
    });
  });

  it("keeps the selector when the backend cannot answer", async () => {
    mocks.invoke.mockRejectedValue(new Error("no such command"));
    renderOptions("gemini");
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("resolve_provider_capability", expect.anything()),
    );
    expect(choice("Gemini cleanup")).toBeInTheDocument();
  });

  it("does not warn when only Polish is on", async () => {
    mocks.polishOn = true;
    renderOptions("gemini");
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("get_ai_settings"));
    expect(screen.queryByText(/cleaned twice/)).not.toBeInTheDocument();
    expect(screen.queryByText("Polish already handles this.")).not.toBeInTheDocument();
  });

  it("warns about double cleanup when Polish and Gemini cleanup are both on", async () => {
    mocks.polishOn = true;
    mocks.settings = { gemini_native_cleanup: true };
    renderOptions("gemini");
    expect(await screen.findByText(/cleaned twice/)).toBeInTheDocument();
  });

  it.each([true, false])("shows the live local filler preference (%s) separately from upload cleanup", async (enabled) => {
    mocks.polishOn = true;
    mocks.settings = {
      transcription_mode: "live_preview",
      gemini_live_streaming: true,
      gemini_native_cleanup: true,
      transcript_remove_fillers: enabled,
    };
    renderOptions("gemini");
    const local = screen.getByRole("switch", { name: "Remove filler words" });
    const upload = screen.getByRole("switch", { name: "Gemini cleanup for uploads" });
    expect(local).toHaveAttribute("aria-checked", String(enabled));
    expect(upload).toBeChecked();
    await userEvent.click(local);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ transcript_remove_fillers: !enabled });
    await userEvent.click(upload);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ gemini_native_cleanup: false });
    expect(screen.queryByText(/cleaned twice/)).not.toBeInTheDocument();
  });

  it("labels fallback cleanup outside English without offering English fillers", () => {
    mocks.settings = { transcription_mode: "live_preview", gemini_live_streaming: true };
    renderOptions("gemini", "de");
    expect(screen.getByRole("switch", { name: "Gemini cleanup for uploads" })).not.toBeChecked();
    expect(screen.queryByRole("switch", { name: "Remove filler words" })).toBeNull();
  });

  it("keeps the upload selector when Live is opted in but Realtime words is off", () => {
    mocks.settings = { transcription_mode: "regular", gemini_live_streaming: true };
    renderOptions("gemini");
    expect(choice("Voicetypr cleanup")).toHaveAttribute("aria-pressed", "true");
  });

  it("is offered for Gemini only", () => {
    renderOptions("openai");
    expect(screen.queryByRole("button", { name: "Gemini cleanup" })).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Gemini cleanup" })).not.toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Remove filler words" })).toBeInTheDocument();
  });
});

describe("Live streaming opt-ins", () => {
  const name = "Stream to OpenAI while you talk";

  beforeEach(() => {
    mocks.settings = {};
    mocks.updateSettings.mockReset().mockResolvedValue(undefined);
    mocks.invoke.mockReset().mockResolvedValue(null);
  });

  it("is off by default and states the price difference", () => {
    renderOptions("openai");
    expect(screen.queryByRole("switch", { name: "Stream to Gemini while you talk" })).toBeNull();
    expect(screen.getByRole("switch", { name })).not.toBeChecked();
    expect(screen.getByText(/\$0\.017\/min instead of \$0\.0045\/min/)).toBeInTheDocument();
  });

  it("saves the opt-in, and Realtime words is offered once the save lands", async () => {
    renderOptions("openai");
    render(<RealtimeWordsRow engine="openai" modelName="openai" />);
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("get_active_stream_capabilities"),
    );
    mocks.invoke.mockImplementation(async (command: unknown) =>
      command === "get_active_stream_capabilities"
        ? { capabilities: { supports_streaming: true } }
        : null,
    );
    await userEvent.click(screen.getByRole("switch", { name }));
    expect(mocks.updateSettings).toHaveBeenCalledWith({ openai_realtime_streaming: true });
    // Rust emits this once the opt-in is saved.
    act(() => mocks.listeners.get("settings-changed")?.forEach((handler) => handler()));
    expect(await screen.findByRole("button", { name: "Realtime" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(screen.getByRole("button", { name: "Batch" })).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps Gemini Live off until explicitly selected", async () => {
    mocks.settings = { openai_realtime_streaming: true };
    renderOptions("gemini");
    const toggle = screen.getByRole("switch", { name: "Stream to Gemini while you talk" });
    expect(toggle).not.toBeChecked();
    expect(screen.getByText(/Gemini cleanup applies only to uploads/)).toBeInTheDocument();
    await userEvent.click(toggle);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ gemini_live_streaming: true });
  });

  it("shows a saved Gemini opt-in and can disable it independently", async () => {
    mocks.settings = { gemini_live_streaming: true };
    renderOptions("gemini");
    const toggle = screen.getByRole("switch", { name: "Stream to Gemini while you talk" });
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ gemini_live_streaming: false });
  });

  it("offers the OpenAI switch only for OpenAI", () => {
    renderOptions("gemini");
    expect(screen.queryByRole("switch", { name })).not.toBeInTheDocument();
  });
});

describe("cloud delivery labels", () => {
  it("says Muse delivers turns, not live words", () => {
    expect(cloudCapabilityLabel("muse")).toBe("Realtime, a sentence at a time · Audio files");
    expect(cloudCapabilityLabel("deepgram")).toBe("Realtime · Audio files");
  });
});
