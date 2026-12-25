import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { useEffect } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

import { invoke } from "@tauri-apps/api/core";
import { SettingsProvider, useSettings } from "./SettingsContext";

const initialSettings = {
  theme: "system",
  update_channel: "stable",
  onboarding_completed: false,
} as AppSettings;

function Probe() {
  const { settings, updateSettings } = useSettings();
  if (!settings) return null;

  return (
    <>
      <span>{settings.update_channel}</span>
      <button type="button" onClick={() => void updateSettings({ theme: "dark" })}>
        Change theme
      </button>
      <button type="button" onClick={() => void updateSettings({ update_channel: "beta" })}>
        Choose beta
      </button>
      <span>{settings.onboarding_completed ? "complete" : "incomplete"}</span>
      <button
        type="button"
        onClick={() =>
          void updateSettings({ onboarding_completed: true }, { publishAfterSave: true }).catch(
            () => undefined,
          )
        }
      >
        Complete onboarding
      </button>
    </>
  );
}

describe("SettingsContext update channel persistence", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") return undefined;
      throw new Error(`Unexpected command: ${command}`);
    });
  });

  it("hands the caller the reason a save was refused and shows the settings as they were", async () => {
    const reason = "Voicetypr couldn't save your settings to disk, so nothing changed.";
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") throw reason;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.theme).toBe("system"));

    let saving: Promise<void> | undefined;
    act(() => {
      saving = result.current.updateSettings({ theme: "dark" });
    });

    await expect(saving).rejects.toBe(reason);
    await waitFor(() => expect(result.current.settings?.theme).toBe("system"));
  });

  it("reads the hidden Nano Metal pilot flag and leaves it out of unrelated saves", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return { ...initialSettings, labs_own_nano_metal: true };
      if (command === "save_settings") return undefined;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.labs_own_nano_metal).toBe(true));

    await act(async () => {
      await result.current.updateSettings({ theme: "dark" });
    });

    expect(invoke).toHaveBeenCalledWith(
      "save_settings",
      expect.objectContaining({ changedKeys: ["theme"] }),
    );
    expect(result.current.settings?.labs_own_nano_metal).toBe(true);
  });

  it("marks only a direct update-channel choice as explicit", async () => {
    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );

    expect(await screen.findByText("stable")).toBeInTheDocument();
    vi.mocked(invoke).mockClear();

    fireEvent.click(screen.getByRole("button", { name: "Change theme" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    const unrelatedArgs = vi.mocked(invoke).mock.calls[0]?.[1] as Record<string, unknown>;
    expect(unrelatedArgs).not.toHaveProperty("updateChannelExplicit");
    // MOI-1257: the snapshot carries the shortcut as last read; only the keys
    // this action changed may be written over a newer shortcut save.
    expect(unrelatedArgs.changedKeys).toEqual(["theme"]);

    vi.mocked(invoke).mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Choose beta" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("save_settings", {
        settings: expect.objectContaining({ update_channel: "beta" }),
        changedKeys: ["update_channel"],
        updateChannelExplicit: true,
      }),
    );
  });

  it("publishes deferred onboarding completion only after save succeeds", async () => {
    let resolveSave: (() => void) | undefined;
    const savePending = new Promise<void>((resolve) => {
      resolveSave = resolve;
    });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") return savePending;
      throw new Error(`Unexpected command: ${command}`);
    });

    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );

    expect(await screen.findByText("incomplete")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Complete onboarding" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_settings", expect.anything()));
    expect(screen.getByText("incomplete")).toBeInTheDocument();
    expect(screen.queryByText("complete")).not.toBeInTheDocument();

    await act(async () => {
      resolveSave?.();
      await savePending;
    });

    expect(await screen.findByText("complete")).toBeInTheDocument();
  });

  it("does not publish rejected onboarding completion and allows retry", async () => {
    let rejectCompletion = true;
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") {
        if (rejectCompletion) throw new Error("settings store unavailable");
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });

    render(
      <SettingsProvider>
        <Probe />
      </SettingsProvider>,
    );

    expect(await screen.findByText("incomplete")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Complete onboarding" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("save_settings", expect.anything()));
    expect(screen.getByText("incomplete")).toBeInTheDocument();

    rejectCompletion = false;
    fireEvent.click(screen.getByRole("button", { name: "Complete onboarding" }));
    expect(await screen.findByText("complete")).toBeInTheDocument();
  });
});

describe("SettingsContext refresh", () => {
  it("causes no consumer re-render when refreshed settings are unchanged", async () => {
    const renders = { count: 0 };
    const latest: { refresh: () => Promise<void>; loading: boolean } = {
      refresh: async () => undefined,
      loading: false,
    };
    let current = { ...initialSettings };
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return { ...current };
      throw new Error(`Unexpected command: ${command}`);
    });
    function Consumer() {
      const ctx = useSettings();
      useEffect(() => {
        latest.refresh = ctx.refreshSettings;
        latest.loading = ctx.isLoading;
        renders.count += 1; // runs after every commit of this consumer
      });
      return <span>{ctx.settings?.theme ?? "none"}</span>;
    }
    render(
      <SettingsProvider>
        <Consumer />
      </SettingsProvider>,
    );
    await screen.findByText("system");
    // The loaded commit's passive effect may still be pending when the DOM shows
    // "system", so wait for it to report the settled state and flush before counting.
    await waitFor(() => expect(latest.loading).toBe(false));
    await act(async () => {});
    const settled = renders.count;
    await act(async () => latest.refresh());
    expect(renders.count).toBe(settled);
    expect(latest.loading).toBe(false);

    current = { ...current, theme: "dark" };
    await act(async () => latest.refresh());
    await screen.findByText("dark");
    expect(renders.count).toBe(settled + 1);
  });
});

describe("SettingsContext adopting values the backend saved", () => {
  it("carries them in later saves and never reverts them when an earlier save fails", async () => {
    let failNext = false;
    const saved: Record<string, unknown>[] = [];
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_settings") return { ...initialSettings, current_model: "soniox", current_model_engine: "soniox" };
      if (command === "save_settings") {
        saved.push((args as { settings: Record<string, unknown> }).settings);
        if (failNext) {
          failNext = false;
          throw new Error("disk");
        }
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.current_model).toBe("soniox"));
    failNext = true;
    let failing: Promise<void> | undefined;
    act(() => {
      failing = result.current.updateSettings({ current_model: "soniox", current_model_engine: "soniox", theme: "dark" });
      result.current.adoptSaved?.({ current_model: "", current_model_engine: "whisper" });
    });
    await expect(failing).rejects.toThrow("disk");
    expect(result.current.settings?.current_model).toBe("");
    await act(async () => {
      await result.current.updateSettings({ onboarding_completed: true });
    });
    expect(saved[saved.length - 1]).toMatchObject({ current_model: "", current_model_engine: "whisper", onboarding_completed: true });
  });
});

describe("SettingsContext work in turn with saves", () => {
  it("makes a save queued meanwhile build its snapshot after the work adopts what the backend saved", async () => {
    const saved: Record<string, unknown>[] = [];
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_settings") return { ...initialSettings, current_model: "soniox", current_model_engine: "soniox" };
      if (command === "save_settings") {
        saved.push((args as { settings: Record<string, unknown> }).settings);
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.current_model).toBe("soniox"));
    let answer: () => void = () => {};
    const native = new Promise<void>((resolve) => { answer = resolve; });
    let work: Promise<void> | undefined;
    let languageSave: Promise<void> | undefined;
    act(() => {
      work = result.current.inSaveQueue?.(async () => {
        await native;
        result.current.adoptSaved?.({ current_model: "", current_model_engine: "whisper" });
      });
      languageSave = result.current.updateSettings({ speech_language: "de" });
    });
    expect(saved).toHaveLength(0);
    await act(async () => {
      answer();
      await work;
      await languageSave;
    });
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({ current_model: "", current_model_engine: "whisper", speech_language: "de" });
  });

  it("skips a publish-after-save update when a newer revision supersedes it", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") return undefined;
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.onboarding_completed).toBe(false));

    let first: Promise<void> | undefined;
    let second: Promise<void> | undefined;
    act(() => {
      first = result.current.updateSettings(
        { onboarding_completed: true },
        { publishAfterSave: true },
      );
      second = result.current.updateSettings(
        { onboarding_completed: false },
        { publishAfterSave: true },
      );
    });
    await act(async () => {
      await first;
      await second;
    });

    const saves = vi.mocked(invoke).mock.calls.filter(([command]) => command === "save_settings");
    expect(saves).toHaveLength(1);
    expect(saves[0]?.[1]).toMatchObject({
      settings: { onboarding_completed: false },
      changedKeys: ["onboarding_completed"],
    });
  });
});

describe("SettingsContext rolling back failed saves", () => {
  async function twoThemeSaves(outcomes: boolean[]) {
    const saved: unknown[] = [];
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") {
        const ok = outcomes[saved.length];
        saved.push((args as { settings: AppSettings }).settings.theme);
        if (!ok) throw new Error("disk");
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.theme).toBe("system"));
    await act(async () => {
      await Promise.allSettled([
        result.current.updateSettings({ theme: "dark" }),
        result.current.updateSettings({ theme: "light" }),
      ]);
    });
    return { saved, result };
  }

  it("returns to the value on disk, not an unsaved edit, when both saves fail", async () => {
    const { result } = await twoThemeSaves([false, false]);
    expect(result.current.settings?.theme).toBe("system");
  });

  it("returns to the earlier save when only the later one fails", async () => {
    const { result, saved } = await twoThemeSaves([true, false]);
    expect(saved).toEqual(["dark", "light"]);
    expect(result.current.settings?.theme).toBe("dark");
  });

  it("skips a queued optimistic save for a key already adopted from the backend", async () => {
    let releaseFirst!: () => void;
    const firstGate = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    const saved: Array<{ theme: string; keys: string[] }> = [];
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") {
        const { settings, changedKeys } = args as { settings: AppSettings; changedKeys: string[] };
        saved.push({ theme: settings.theme, keys: changedKeys });
        if (saved.length === 1) await firstGate;
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.theme).toBe("system"));

    let first!: Promise<void>;
    let queued!: Promise<void>;
    act(() => {
      first = result.current.updateSettings({ update_channel: "beta" });
      queued = result.current.updateSettings({ theme: "dark" });
      result.current.adoptSaved?.({ theme: "light" });
    });
    await act(async () => {
      releaseFirst();
      await Promise.all([first, queued]);
    });

    expect(saved).toEqual([{ theme: "light", keys: ["update_channel"] }]);
    expect(result.current.settings?.theme).toBe("light");
  });

  it("leaves another action's unsaved edit out of a save", async () => {
    const snapshots: AppSettings[] = [];
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_settings") return initialSettings;
      if (command === "save_settings") {
        snapshots.push((args as { settings: AppSettings }).settings);
        return undefined;
      }
      throw new Error(`Unexpected command: ${command}`);
    });
    const { result } = renderHook(() => useSettings(), { wrapper: SettingsProvider });
    await waitFor(() => expect(result.current.settings?.theme).toBe("system"));
    await act(async () => {
      await Promise.all([
        result.current.updateSettings({ theme: "dark" }),
        result.current.updateSettings({ update_channel: "beta" }),
      ]);
    });
    expect(snapshots[0]).toMatchObject({ theme: "dark", update_channel: "stable" });
    expect(snapshots[1]).toMatchObject({ theme: "dark", update_channel: "beta" });
  });
});
