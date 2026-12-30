import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings, TranscriptionHistory } from "@/types";
import type { KeptRecording } from "@/lib/home-needs";
import { invoke } from "@tauri-apps/api/core";
import { takeHistoryInspection } from "@/lib/history-inspection";
import { DISCARD_UNDO_MS } from "@/lib/kept-discard";
import { toast, Toaster } from "sonner";
import { OverviewTab } from "./OverviewTab";

const mock = vi.hoisted(() => ({
  settings: { hotkey: "Alt+Space", current_model: "parakeet-tdt-0.6b-v3", current_model_engine: "parakeet", speech_language: "en", recording_mode: "push_to_talk", transcription_mode: "live_preview" } as Partial<AppSettings>,
  readiness: { hasAccessibilityPermission: true as boolean | null, canRecord: true, selectedModelAvailable: true as boolean | null, remoteSelected: false, remoteAvailable: true, licenseValid: true, licenseStatus: "licensed" as string | null, hasMicrophonePermission: true },
  downloadProgress: {} as Record<string, number>,
  shortcutBindings: [] as Array<{ id: string; action: string; shortcut: string; trigger: string; enabled: boolean; allow_risky_combo: boolean; trigger_kind: string; modifier: { modifier: string; side: string } }>,
  mac: true,
  polishOn: true,
  statusPending: false,
  kept: [] as KeptRecording[],
  update: { available: null as null | { version: string }, checking: false, install: "idle" as "idle" | "prompting" | "installing" | "restart_pending", restartVersion: null as string | null },
  words: 3,
  recent: { history: [] as TranscriptionHistory[], totalCount: 0, isLoading: false, loadError: null as string | null, refreshHistory: vi.fn(async () => {}) },
  promptInstall: vi.fn(),
  restartNow: vi.fn(),
  refreshKept: vi.fn(),
}));

vi.mock("@/contexts/ReadinessContext", () => ({ useReadiness: () => mock.readiness }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: mock.settings }) }));
vi.mock("@/hooks/useKeptRecordings", () => ({ useKeptRecordings: () => ({ kept: mock.kept, refresh: mock.refreshKept }) }));
vi.mock("@/hooks/useUpdateStatus", () => ({ useUpdateStatus: () => ({ ...mock.update, lastChecked: null, result: "idle", checkNow: vi.fn(), promptInstall: mock.promptInstall, restartNow: mock.restartNow }) }));
vi.mock("@/state/writingSettings", () => ({ useWritingSettings: (select: (state: unknown) => unknown) => select({ settings: { custom_words: Array.from({ length: mock.words }, () => ({})), replacements: [], snippets: [] }, loaded: true, load: vi.fn() }) }));
vi.mock("@/hooks/useTranscriptionHistory", () => ({ useTranscriptionHistory: () => mock.recent }));
vi.mock("@/contexts/ModelManagementContext", () => ({ useDownloadProgress: (select?: (p: Record<string, number>) => unknown) => select ? select(mock.downloadProgress) : mock.downloadProgress }));
vi.mock("./overview/useActiveRemoteLabel", () => ({ useActiveRemoteLabel: () => null }));
vi.mock("@/lib/platform", () => ({ get isMacOS() { return mock.mac; } }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async (command: string) => {
  if (command === "get_ai_settings") return mock.statusPending ? new Promise(() => {}) : { enabled: mock.polishOn, polishReady: mock.polishOn };
  if (command === "get_current_recording_state") return { state: "idle" };
  if (command === "retry_kept_dictation" || command === "discard_kept_dictation" || command === "transcribe_anyway") return undefined;
  if (command === "get_effective_primary_shortcut") {
    const native = mock.settings.hotkey ? null : mock.shortcutBindings.find((binding) => binding.enabled && (binding.action === "hold_to_record" || binding.action === "toggle_recording"));
    return {
      binding: native ?? null,
      hotkey: mock.settings.hotkey || (native ? null : "CommandOrControl+Shift+Space"),
      mode: native?.action === "hold_to_record" || (!native && mock.settings.recording_mode === "push_to_talk") ? "hold" : "toggle",
    };
  }
  return { preset: "CleanDictation" };
}) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

function dictation(overrides: Partial<TranscriptionHistory>): TranscriptionHistory {
  return {
    id: "d1",
    text: "Let's move the sync to Thursday at three and I'll send the notes before.",
    timestamp: new Date(Date.now() - 2 * 60_000),
    model: "parakeet-tdt-0.6b-v3",
    status: "completed",
    writing: {
      source: "desktop_recording",
      engine: "parakeet",
      audio_duration_ms: 14_000,
      ai_applied: true,
      context_hint: { app_name: "Zed" },
    },
    ...overrides,
  };
}

beforeEach(() => {
  mock.settings = { hotkey: "Alt+Space", current_model: "parakeet-tdt-0.6b-v3", current_model_engine: "parakeet", speech_language: "en", recording_mode: "push_to_talk", transcription_mode: "live_preview" };
  mock.readiness = { canRecord: true, selectedModelAvailable: true, remoteSelected: false, remoteAvailable: true, licenseValid: true, licenseStatus: "licensed", hasMicrophonePermission: true, hasAccessibilityPermission: true };
  mock.downloadProgress = {};
  mock.shortcutBindings = [];
  mock.mac = true;
  mock.polishOn = true;
  mock.statusPending = false;
  mock.kept = [];
  mock.update = { available: null, checking: false, install: "idle", restartVersion: null };
  mock.words = 3;
  mock.recent = { ...mock.recent, history: [], totalCount: 0, isLoading: false, loadError: null, refreshHistory: vi.fn(async () => {}) };
  mock.promptInstall.mockClear();
  mock.refreshKept.mockClear();
  vi.mocked(invoke).mockClear();
  takeHistoryInspection();
});

describe("Home hero", () => {
  it("shows the real hold-to-talk shortcut as tactile keycaps", () => {
    render(<OverviewTab />);
    expect(screen.getByRole("heading", { name: /Hold.+and speak/ })).toBeInTheDocument();
    expect(within(screen.getByRole("heading", { name: /Hold.+and speak/ })).getByLabelText("⌥ + Space")).toBeInTheDocument();
    const heading = screen.getByRole("heading", { name: /Hold.+and speak/ });
    expect(within(heading).getByText("⌥").tagName).toBe("KBD");
    expect(within(heading).getByText("Space").tagName).toBe("KBD");
    expect(screen.getByText("Let go and your words appear where your cursor is.")).toBeInTheDocument();
  });

  it("uses Press copy and platform keycaps in toggle mode on Windows", () => {
    mock.mac = false;
    mock.settings = { ...mock.settings, hotkey: "Control+Alt+Space", recording_mode: "toggle" };
    render(<OverviewTab />);
    expect(screen.getByRole("heading", { name: /Press.+to start and stop/ })).toBeInTheDocument();
    expect(within(screen.getByRole("heading", { name: /Press.+to start and stop/ })).getByLabelText("Ctrl + Alt + Space")).toBeInTheDocument();
    expect(screen.getByText("Press again and your words appear where your cursor is.")).toBeInTheDocument();
  });

  it("shows the enabled native Hold shortcut and its effective mode despite a stale toggle setting and disabled preferred id", async () => {
    mock.settings = { ...mock.settings, hotkey: "", recording_mode: "toggle" };
    mock.shortcutBindings = [
      { id: "onboarding-primary-hold", action: "hold_to_record", shortcut: "", trigger: "hold", enabled: false, allow_risky_combo: false, trigger_kind: "modifier_hold", modifier: { modifier: "meta", side: "left" } },
      { id: "active-native", action: "hold_to_record", shortcut: "", trigger: "hold", enabled: true, allow_risky_combo: false, trigger_kind: "modifier_hold", modifier: { modifier: "alt", side: "right" } },
    ];
    render(<OverviewTab />);
    expect((await screen.findAllByText("Right ⌥"))[0]?.tagName).toBe("KBD");
    expect(screen.getByText("Let go and your words appear where your cursor is.")).toBeInTheDocument();
    expect(screen.queryByText("Left ⌘")).not.toBeInTheDocument();
    expect(screen.queryByText("your recording shortcut")).not.toBeInTheDocument();
  });


  it("surfaces an active model download as a compact hero status without treating it as a problem", async () => {
    mock.readiness = { ...mock.readiness, canRecord: false, selectedModelAvailable: false };
    mock.downloadProgress = { "parakeet-tdt-0.6b-v3": 42 };
    const onNavigate = vi.fn();
    const user = userEvent.setup();
    const { rerender } = render(<OverviewTab onNavigate={onNavigate} />);
    const statusButton = screen.getByRole("button", { name: "Downloading Parakeet v3 · 42%" });
    expect(statusButton).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Needs you" })).not.toBeInTheDocument();
    await user.click(statusButton);
    expect(onNavigate).toHaveBeenCalledWith("transcription");
    mock.downloadProgress = {};
    rerender(<OverviewTab onNavigate={onNavigate} />);
    expect(screen.queryByRole("button", { name: /Downloading/ })).not.toBeInTheDocument();
    mock.settings = { ...mock.settings, current_model: "other-model" };
    rerender(<OverviewTab onNavigate={onNavigate} />);
    expect(screen.queryByRole("button", { name: /42%/ })).not.toBeInTheDocument();
  });

  it.each([{ bindings: [] }, { bindings: [{ id: "onboarding-primary-hold", action: "hold_to_record", shortcut: "", trigger: "hold", enabled: false, allow_risky_combo: false, trigger_kind: "modifier_hold", modifier: { modifier: "alt", side: "right" } }] }])(
    "shows the backend fallback for empty or disabled-only native bindings",
    async ({ bindings }) => {
      mock.settings = { ...mock.settings, hotkey: "", recording_mode: "toggle" };
      mock.shortcutBindings = bindings;
      render(<OverviewTab />);
      expect((await screen.findAllByLabelText("⌘ + ⇧ + Space"))[0]).toBeInTheDocument();
    },
  );
});

describe("Recent dictations", () => {
  it("renders rich rows with brand fallback, polish, relative time, facts and copy feedback", async () => {
    const item = dictation({});
    mock.recent = { ...mock.recent, history: [item], totalCount: 6, isLoading: false };
    const onNavigate = vi.fn();
    const user = userEvent.setup();
    render(<OverviewTab onNavigate={onNavigate} />);

    const section = screen.getByRole("region", { name: "Recent dictations" });
    expect(within(section).getByText("Zed")).toBeInTheDocument();
    expect(within(section).getByText("2m ago")).toBeInTheDocument();
    expect(within(section).getByText("Polished")).toBeInTheDocument();
    expect(within(section).getByText("14s · 14 words")).toBeInTheDocument();
    expect(within(section).getByText(item.text)).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: "View history" })).toBeInTheDocument();
    expect(document.querySelector('[data-brand="app-generic-app"]')).toBeInTheDocument();

    const writeText = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    await user.click(within(section).getByRole("button", { name: "Copy dictation from Zed" }));
    expect(writeText).toHaveBeenCalledWith(item.text);
    expect(await within(section).findByRole("button", { name: "Copied dictation from Zed" })).toBeInTheDocument();

    await user.click(within(section).getByRole("button", { name: "Open dictation from Zed in History" }));
    expect(onNavigate).toHaveBeenCalledWith("history");
    expect(takeHistoryInspection()).toBe("d1");
  });

  it("shows a calm empty state when there are no dictations", () => {
    render(<OverviewTab />);
    const section = screen.getByRole("region", { name: "Recent dictations" });
    expect(within(section).getByText("No dictations yet")).toBeInTheDocument();
    expect(within(section).getByText(/Your latest words will appear here/)).toBeInTheDocument();
  });

  it("shows skeleton rows while history loads", () => {
    mock.recent = { ...mock.recent, history: [], totalCount: 0, isLoading: true };
    render(<OverviewTab />);
    expect(screen.getByLabelText("Loading recent dictations")).toBeInTheDocument();
  });
});

describe("Home attention and tips", () => {
  it.each([
    ["license", { licenseValid: false, licenseStatus: "expired", canRecord: false }, "License needs attention", "license", undefined],
    ["microphone mac", { hasMicrophonePermission: false, canRecord: false }, "Microphone access needed", undefined, "advanced"],
    ["remote", { remoteSelected: true, remoteAvailable: false, canRecord: false }, "Remote source unavailable", "transcription", undefined],
    ["missing model", { canRecord: false, selectedModelAvailable: false }, "No model yet", "transcription", undefined],
  ])("lists %s under Needs you and routes its fix", async (_case, readiness, label, screenId, pane) => {
    mock.readiness = { ...mock.readiness, ...readiness };
    const onNavigate = vi.fn(); const onNavigateSettingsPane = vi.fn();
    render(<OverviewTab onNavigate={onNavigate} onNavigateSettingsPane={onNavigateSettingsPane} />);
    const section = screen.getByRole("region", { name: "Needs you" });
    await userEvent.setup().click(within(section).getByRole("button", { name: new RegExp(label) }));
    if (pane) expect(onNavigateSettingsPane).toHaveBeenCalledWith(pane);
    else expect(onNavigate).toHaveBeenCalledWith(screenId);
  });

  it("routes a denied Windows microphone to Recording", async () => {
    mock.mac = false; mock.readiness = { ...mock.readiness, hasMicrophonePermission: false, canRecord: false };
    const onNavigate = vi.fn();
    render(<OverviewTab onNavigate={onNavigate} />);
    await userEvent.setup().click(screen.getByRole("button", { name: /Microphone access needed/ }));
    expect(onNavigate).toHaveBeenCalledWith("recording");
  });

  it("puts the license problem ahead of an online remote source", () => {
    mock.readiness = { ...mock.readiness, remoteSelected: true, remoteAvailable: true, licenseValid: false, licenseStatus: "expired", canRecord: false };
    render(<OverviewTab />);
    expect(screen.getByRole("button", { name: /License needs attention/ })).toBeInTheDocument();
  });

  it("opens the Cloud card for a missing API key", async () => {
    mock.settings = { ...mock.settings, current_model: "soniox", current_model_engine: "soniox" };
    mock.readiness = { ...mock.readiness, canRecord: false, selectedModelAvailable: false };
    const onNavigate = vi.fn(); const onSourceFilterChange = vi.fn();
    render(<OverviewTab onNavigate={onNavigate} onSourceFilterChange={onSourceFilterChange} />);
    await userEvent.setup().click(screen.getByRole("button", { name: /Needs an API key/ }));
    expect(onSourceFilterChange).toHaveBeenCalledWith("cloud");
    expect(onNavigate).toHaveBeenCalledWith("transcription");
  });

  it("asks for Accessibility on macOS only", () => {
    mock.readiness = { ...mock.readiness, hasAccessibilityPermission: false };
    const { unmount } = render(<OverviewTab />);
    expect(screen.getByText("Accessibility access needed")).toBeInTheDocument();
    unmount();
    mock.mac = false;
    render(<OverviewTab />);
    expect(screen.queryByText("Accessibility access needed")).not.toBeInTheDocument();
  });

  it("keeps the recovery actions integrated without showing extra tips when nothing applies", () => {
    mock.polishOn = true; mock.words = 3;
    render(<OverviewTab />);
    expect(screen.getByRole("heading", { name: /Hold.+and speak/ })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Needs you" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Get more out of Voicetypr" })).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Recent dictations" })).toBeInTheDocument();
  });

  it("offers Retry for a kept recording and refreshes afterwards", async () => {
    mock.kept = [{ id: "k1", engine_short: "Soniox", alt_engine_short: "Parakeet v3", alt_engine_id: "parakeet-tdt-0.6b-v3", remaining_ms: 540_000, busy: false }];
    render(<OverviewTab />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getByText("A recording was kept")).toBeInTheDocument();
    expect(within(section).getByText(/Audio kept for 9 more minutes/)).toBeInTheDocument();
    await userEvent.setup().click(within(section).getByRole("button", { name: /Retry/ }));
    expect(invoke).toHaveBeenCalledWith("retry_kept_dictation", { id: "k1", engine: "parakeet-tdt-0.6b-v3" });
    await waitFor(() => expect(mock.refreshKept).toHaveBeenCalled());
  });

  it("offers Home Discard even with saving Never, live preview and Parakeet v3", async () => {
    mock.settings.save_recordings = false;
    mock.kept = [{ id: "k1", engine_short: "Parakeet v3", alt_engine_short: null, alt_engine_id: null, remaining_ms: 540_000, busy: false }];
    render(<OverviewTab />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getByRole("button", { name: /Retry/ })).toBeEnabled();
    vi.useFakeTimers();
    try {
      fireEvent.click(within(section).getByRole("button", { name: /Discard/ }));
      expect(screen.queryByRole("region", { name: "Needs you" })).not.toBeInTheDocument();
      expect(invoke).not.toHaveBeenCalledWith("discard_kept_dictation", expect.anything());
      await vi.advanceTimersByTimeAsync(DISCARD_UNDO_MS);
    } finally {
      vi.useRealTimers();
    }
    expect(invoke).toHaveBeenCalledWith("discard_kept_dictation", { id: "k1" });
    expect(mock.refreshKept).toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("retry_kept_dictation", expect.anything());
  });

  it("brings a discarded recording back on Undo without deleting its audio", async () => {
    mock.kept = [{ id: "undo-me", engine_short: "Parakeet v3", alt_engine_short: null, alt_engine_id: null, remaining_ms: 540_000, busy: false }];
    toast.dismiss();
    render(<><OverviewTab /><Toaster /></>);
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole("button", { name: /Discard/ }));
      await vi.advanceTimersByTimeAsync(100);
      fireEvent.click(screen.getByRole("button", { name: "Undo" }));
      expect(screen.getByRole("button", { name: /Discard/ })).toBeInTheDocument();
      await vi.advanceTimersByTimeAsync(DISCARD_UNDO_MS * 2);
    } finally {
      vi.useRealTimers();
    }
    expect(invoke).not.toHaveBeenCalledWith("discard_kept_dictation", expect.anything());
  });

  it("says history failed to load instead of claiming there are no dictations", async () => {
    mock.recent = { ...mock.recent, loadError: "Couldn't load history" };
    render(<OverviewTab />);
    expect(screen.queryByText("No dictations yet")).not.toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: "Try again" }));
    expect(mock.recent.refreshHistory).toHaveBeenCalledOnce();
  });

  it("keeps no-speech audio in Home after closing its island card", async () => {
    mock.kept = [{ id: "quiet", kind: "no_speech", engine_short: "Parakeet v3", alt_engine_short: null, alt_engine_id: null, remaining_ms: 20_000, busy: false }];
    render(<OverviewTab />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getByRole("button", { name: /Discard/ })).toBeEnabled();
    await userEvent.setup().click(within(section).getByRole("button", { name: /Transcribe anyway/ }));
    expect(invoke).toHaveBeenCalledWith("transcribe_anyway", { id: "quiet" });
  });

  it("shows a ready update with Install that opens the update dialog", async () => {
    mock.update = { available: { version: "2.1.0-beta.6" }, checking: false, install: "idle", restartVersion: null };
    render(<OverviewTab />);
    expect(screen.getByText("Update ready · 2.1.0-beta.6")).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: /Install/ }));
    expect(mock.promptInstall).toHaveBeenCalledOnce();
  });

  it("disables Install while an install runs, then offers Restart", async () => {
    mock.update = { available: { version: "2.1.0-beta.6" }, checking: false, install: "installing", restartVersion: null };
    const view = render(<OverviewTab />);
    expect(screen.getByRole("button", { name: /Installing/ })).toBeDisabled();
    view.unmount();
    mock.update = { available: null, checking: false, install: "restart_pending", restartVersion: "2.1.0-beta.6" };
    render(<OverviewTab />);
    expect(screen.queryByRole("button", { name: /Install:/ })).not.toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: /Restart/ }));
    expect(mock.restartNow).toHaveBeenCalledOnce();
    expect(mock.promptInstall).not.toHaveBeenCalled();
  });

  it("suggests Polish only while it is off and words only while the dictionary is empty", async () => {
    mock.polishOn = false; mock.words = 0;
    const onNavigate = vi.fn();
    const { unmount } = render(<OverviewTab onNavigate={onNavigate} />);
    const section = await screen.findByRole("region", { name: "Get more out of Voicetypr" });
    expect(await within(section).findByText("Turn on Polish")).toBeInTheDocument();
    expect(within(section).getByText("Teach it your words")).toBeInTheDocument();
    const user = userEvent.setup();
    await user.click(within(section).getByRole("button", { name: /Set up/ }));
    await user.click(within(section).getByRole("button", { name: /Add words/ }));
    expect(onNavigate.mock.calls.map(([id]) => id)).toEqual(["polish", "dictionary"]);
    unmount();
    mock.polishOn = true; mock.words = 2;
    render(<OverviewTab />);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_ai_settings"));
    expect(screen.queryByText("Turn on Polish")).not.toBeInTheDocument();
    expect(screen.queryByText("Teach it your words")).not.toBeInTheDocument();
  });

  it("never suggests turning Polish on before Voicetypr knows whether it will run", async () => {
    mock.polishOn = false; mock.statusPending = true; mock.words = 0;
    render(<OverviewTab />);
    expect(await screen.findByText("Teach it your words")).toBeInTheDocument();
    expect(screen.queryByText("Turn on Polish")).not.toBeInTheDocument();
  });

  it("offers provider setup when no Polish provider is connected", async () => {
    mock.polishOn = false; mock.words = 0;
    render(<OverviewTab />);
    expect(await screen.findByText("Turn on Polish")).toBeInTheDocument();
  });

  it("hides a tip's section when only one applies", async () => {
    mock.polishOn = false; mock.words = 4;
    render(<OverviewTab />);
    expect(await screen.findByText("Turn on Polish")).toBeInTheDocument();
    expect(screen.queryByText("Teach it your words")).not.toBeInTheDocument();
  });
});
