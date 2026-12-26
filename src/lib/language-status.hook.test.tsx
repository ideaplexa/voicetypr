import { act, renderHook, waitFor } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn());
const settingsState = vi.hoisted(() => ({ settings: null as import("@/types").AppSettings | null }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: settingsState.settings }),
}));

import { useLanguageStatus, type LanguageStatus } from "@/lib/language-status";
import type { AppSettings } from "@/types";

const honoured: LanguageStatus = {
  resolution: { status: "honoured", language: "en" },
  alternative: null,
  supported: ["en"],
  source_label: "Base (English)",
  download: null,
  no_local_model: false,
};

const baseSettings: AppSettings = {
  hotkey: "CommandOrControl+Shift+Space",
  current_model: "base.en",
  current_model_engine: "whisper",
  speech_language: "en",
  theme: "system",
  spoken_languages: ["en"],
  transcription_acceleration: "auto",
};

const statusCalls = () =>
  invokeMock.mock.calls.filter(([command]) => command === "get_language_status").length;

async function settle() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("useLanguageStatus invalidation", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_language_status") return honoured;
      return undefined;
    });
    settingsState.settings = { ...baseSettings };
  });

  async function renderLoaded() {
    const rendered = renderHook(
      ({ settings }: { settings: AppSettings }) => {
        settingsState.settings = settings;
        return useLanguageStatus();
      },
      { initialProps: { settings: settingsState.settings ?? baseSettings } },
    );
    await waitFor(() => expect(rendered.result.current).not.toBeNull());
    await settle();
    return rendered;
  }

  it("re-reads when settings-changed may mean a cloud API model changed", async () => {
    settingsState.settings = {
      ...baseSettings,
      current_model: "deepgram",
      current_model_engine: "deepgram",
    };
    await renderLoaded();
    const before = statusCalls();

    await act(async () => emit("settings-changed", null));

    await waitFor(() => expect(statusCalls()).toBe(before + 1));
  });

  it.each(["stt-key-saved", "stt-key-removed"])("re-reads after %s", async (event) => {
    await renderLoaded();
    const before = statusCalls();

    await act(async () => emit(event, null));

    await waitFor(() => expect(statusCalls()).toBe(before + 1));
  });

  it("re-reads when spoken_languages changes", async () => {
    const { rerender } = await renderLoaded();
    const before = statusCalls();
    rerender({ settings: { ...baseSettings, spoken_languages: ["en", "de"] } });

    await waitFor(() => expect(statusCalls()).toBe(before + 1));
  });

  it("re-reads when transcription acceleration changes", async () => {
    const { rerender } = await renderLoaded();
    const before = statusCalls();
    rerender({ settings: { ...baseSettings, transcription_acceleration: "cpu" } });

    await waitFor(() => expect(statusCalls()).toBe(before + 1));
  });

  it("does not re-read for an unrelated settings object change", async () => {
    const { rerender } = await renderLoaded();
    const before = statusCalls();
    rerender({ settings: { ...baseSettings, theme: "dark" } });
    await settle();

    expect(statusCalls()).toBe(before);
  });

  it("canonicalizes spoken_languages before keying the status", async () => {
    settingsState.settings = { ...baseSettings, spoken_languages: ["en", "de"] };
    const { rerender } = await renderLoaded();
    const before = statusCalls();
    rerender({ settings: { ...baseSettings, spoken_languages: ["de", "en", "de", "not-a-language"] } });
    await settle();

    expect(statusCalls()).toBe(before);
  });

  it("keeps the previous answer up while an event-only re-read is in flight", async () => {
    const { result } = await renderLoaded();
    invokeMock.mockImplementation(() => new Promise(() => {}));
    const before = statusCalls();

    await act(async () => emit("settings-changed", null));

    await waitFor(() => expect(statusCalls()).toBe(before + 1));
    expect(result.current).toEqual(honoured);
  });

  it("hides the previous answer as soon as the language changes", async () => {
    const { result, rerender } = await renderLoaded();
    invokeMock.mockImplementation(() => new Promise(() => {}));

    rerender({ settings: { ...baseSettings, speech_language: "de" } });

    expect(result.current).toBeNull();
  });
});
