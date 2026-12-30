import { act, renderHook, waitFor } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings, LocalLightStatus } from "@/types";

const invokeMock = vi.hoisted(() => vi.fn());
const settingsState = vi.hoisted(() => ({ settings: null as AppSettings | null }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: settingsState.settings }),
}));

import { usePolishCanRun } from "@/lib/polish-ready";

const baseSettings: AppSettings = {
  hotkey: "CommandOrControl+Shift+Space",
  current_model: "base.en",
  current_model_engine: "whisper",
  speech_language: "en",
  theme: "system",
  polish_keep_words: false,
  final_text_language: "same_as_transcript",
  transcription_task: "transcribe",
};

const baseLocalLight: LocalLightStatus = {
  supported: true,
  platform: "macos",
  enabled: true,
  published: true,
  state: { state: "not_installed" },
  download_size: 200_000_000,
  model_size: 190_000_000,
  installed_size: 0,
};

const localLightCalls = () =>
  invokeMock.mock.calls.filter(([command]) => command === "get_local_light_status").length;

describe("usePolishCanRun delivery events", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    settingsState.settings = { ...baseSettings };
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_ai_settings") {
        return { enabled: false, polishReady: false };
      }
      if (command === "get_enhancement_options") {
        return { preset: "CleanDictation" };
      }
      if (command === "get_local_light_status") {
        return baseLocalLight;
      }
      return undefined;
    });
  });

  it("updates readiness in place on local-light-delivery-changed without re-invoking IPC", async () => {
    const { result } = renderHook(() => usePolishCanRun());

    await waitFor(() => expect(result.current).toBe("needs_provider"));
    expect(localLightCalls()).toBe(1);
    const totalCallsAfterMount = invokeMock.mock.calls.length;

    // Duplicate state and download progress chunks must not trigger any IPC round-trips.
    await act(async () => {
      await emit("local-light-delivery-changed", { state: "not_installed" });
      await emit("local-light-delivery-changed", {
        state: "downloading",
        received: 100,
        total: 1000,
      });
      await emit("local-light-delivery-changed", {
        state: "downloading",
        received: 500,
        total: 1000,
      });
    });
    expect(invokeMock.mock.calls.length).toBe(totalCallsAfterMount);
    expect(result.current).toBe("needs_provider");

    // Transitioning to ready updates readiness immediately without re-invoking backend commands.
    await act(async () => {
      await emit("local-light-delivery-changed", { state: "ready" });
    });
    await waitFor(() => expect(result.current).toBe("works"));
    expect(invokeMock.mock.calls.length).toBe(totalCallsAfterMount);

    // Explicit polish option changes still reload from the backend.
    await act(async () => {
      await emit("polish-options-changed", null);
    });
    await waitFor(() => expect(localLightCalls()).toBe(2));
  });
});
