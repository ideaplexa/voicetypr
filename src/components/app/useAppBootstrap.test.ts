import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "@/types";
import { useAppBootstrap } from "./useAppBootstrap";

const { invokeMock, getVersionMock, loadApiKeysMock, updateServiceMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  getVersionMock: vi.fn(),
  loadApiKeysMock: vi.fn(),
  updateServiceMock: {
    initialize: vi.fn(),
    dispose: vi.fn(),
    getJustUpdatedVersion: vi.fn(),
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/app", () => ({
  getVersion: () => getVersionMock(),
}));

vi.mock("@/utils/keyring", () => ({
  loadApiKeysToCache: () => loadApiKeysMock(),
}));

vi.mock("@/services/updateService", () => ({
  updateService: updateServiceMock,
}));

function makeSettings(overrides: Partial<AppSettings> = {}): AppSettings {
  return {
    onboarding_completed: true,
    transcription_cleanup_days: 30,
    check_updates_automatically: true,
    update_channel: "stable",
    theme: "light",
    hotkey: "CommandOrControl+Space",
    ...overrides,
  } as AppSettings;
}

describe("useAppBootstrap", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.clearAllMocks();
    invokeMock.mockResolvedValue(undefined);
    getVersionMock.mockResolvedValue("2.5.0");
    loadApiKeysMock.mockResolvedValue(true);
    updateServiceMock.initialize.mockResolvedValue(undefined);
    updateServiceMock.getJustUpdatedVersion.mockReturnValue(null);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("does not re-run startup side effects or dispose updateService when unrelated settings change", async () => {
    const initial = makeSettings({ theme: "light", hotkey: "CommandOrControl+Space" });
    const { rerender, unmount } = renderHook(
      ({ settings }: { settings: AppSettings | null }) => useAppBootstrap(settings),
      { initialProps: { settings: null as AppSettings | null } },
    );

    // Nothing runs before settings hydrate
    await act(async () => {
      await vi.advanceTimersByTimeAsync(150);
    });
    expect(loadApiKeysMock).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalled();
    expect(updateServiceMock.initialize).not.toHaveBeenCalled();

    // Hydrate settings -> one-shot boot + update service init run once
    rerender({ settings: initial });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(150);
    });
    expect(loadApiKeysMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith("cleanup_old_transcriptions", { days: 30 });
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(updateServiceMock.initialize).toHaveBeenCalledTimes(1);
    expect(updateServiceMock.dispose).not.toHaveBeenCalled();

    // Mutate unrelated settings (theme, hotkey, cleanup days, etc.)
    rerender({
      settings: makeSettings({
        theme: "dark",
        hotkey: "Alt+Space",
        transcription_cleanup_days: 7,
      }),
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(150);
    });

    expect(loadApiKeysMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(updateServiceMock.initialize).toHaveBeenCalledTimes(1);
    expect(updateServiceMock.dispose).not.toHaveBeenCalled();

    // Changing update settings re-initializes only updateService, never boot tasks
    rerender({
      settings: makeSettings({
        theme: "dark",
        update_channel: "beta",
      }),
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(150);
    });

    expect(updateServiceMock.dispose).toHaveBeenCalledTimes(1);
    expect(updateServiceMock.initialize).toHaveBeenCalledTimes(2);
    expect(loadApiKeysMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledTimes(1);

    unmount();
    expect(updateServiceMock.dispose).toHaveBeenCalledTimes(2);
  });
});
