import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings, LicenseStatus } from "@/types";
import type { KeptRecording } from "@/lib/home-needs";
import { invoke } from "@tauri-apps/api/core";
import { DISCARD_UNDO_MS } from "@/lib/kept-discard";
import { toast, Toaster } from "sonner";
import { HistoryNotices } from "./HistoryNotices";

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
  license: { status: "licensed" } as LicenseStatus | null,
  promptInstall: vi.fn(),
  restartNow: vi.fn(),
  refreshKept: vi.fn(),
}));

vi.mock("@/contexts/ReadinessContext", () => ({ useReadiness: () => mock.readiness }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: mock.settings }) }));
vi.mock("@/hooks/useKeptRecordings", () => ({ useKeptRecordings: () => ({ kept: mock.kept, refresh: mock.refreshKept }) }));
vi.mock("@/hooks/useUpdateStatus", () => ({ useUpdateStatus: () => ({ ...mock.update, lastChecked: null, result: "idle", checkNow: vi.fn(), promptInstall: mock.promptInstall, restartNow: mock.restartNow }) }));
vi.mock("@/state/writingSettings", () => ({ useWritingSettings: (select: (state: unknown) => unknown) => select({ settings: { custom_words: Array.from({ length: mock.words }, () => ({})), replacements: [], snippets: [] }, loaded: true, load: vi.fn() }) }));
vi.mock("@/contexts/LicenseContext", () => ({ useLicense: () => ({ status: mock.license, checkFailed: false }) }));
vi.mock("@/contexts/ModelManagementContext", () => ({ useDownloadProgress: (select?: (p: Record<string, number>) => unknown) => select ? select(mock.downloadProgress) : mock.downloadProgress }));
vi.mock("./useActiveRemoteLabel", () => ({ useActiveRemoteLabel: () => null }));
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
      mode: native?.action === "hold_to_record" || (!native && mock.settings.recording_mode === "push_to_talk") ? "hold" : mock.settings.recording_mode === "hybrid" ? "hybrid" : "toggle",
    };
  }
  return null;
}) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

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
  mock.license = { status: "licensed" };
  mock.promptInstall.mockClear();
  mock.refreshKept.mockClear();
  vi.mocked(invoke).mockClear();
});

describe("History notices", () => {
  it.each([
    ["license", { licenseValid: false, licenseStatus: "expired", canRecord: false }, "Trial ended", "license", undefined],
    ["microphone mac", { hasMicrophonePermission: false, canRecord: false }, "Microphone access needed", undefined, "advanced"],
    ["remote", { remoteSelected: true, remoteAvailable: false, canRecord: false }, "Remote source unavailable", "transcription", undefined],
    ["missing model", { canRecord: false, selectedModelAvailable: false }, "No model yet", "transcription", undefined],
  ])("lists %s under Needs you and routes its fix", async (_case, readiness, label, screenId, pane) => {
    mock.readiness = { ...mock.readiness, ...readiness };
    const onNavigate = vi.fn(); const onNavigateSettingsPane = vi.fn();
    render(<HistoryNotices onNavigate={onNavigate} onNavigateSettingsPane={onNavigateSettingsPane} />);
    const section = screen.getByRole("region", { name: "Needs you" });
    await userEvent.setup().click(within(section).getByRole("button", { name: new RegExp(label) }));
    if (pane) expect(onNavigateSettingsPane).toHaveBeenCalledWith(pane);
    else expect(onNavigate).toHaveBeenCalledWith(screenId);
  });

  it("routes a denied Windows microphone to Recording", async () => {
    mock.mac = false; mock.readiness = { ...mock.readiness, hasMicrophonePermission: false, canRecord: false };
    const onNavigate = vi.fn();
    render(<HistoryNotices onNavigate={onNavigate} />);
    await userEvent.setup().click(screen.getByRole("button", { name: /Microphone access needed/ }));
    expect(onNavigate).toHaveBeenCalledWith("recording");
  });

  it("puts the license problem ahead of an online remote source", () => {
    mock.readiness = { ...mock.readiness, remoteSelected: true, remoteAvailable: true, licenseValid: false, licenseStatus: "expired", canRecord: false };
    render(<HistoryNotices />);
    expect(screen.getByRole("button", { name: /Trial ended/ })).toBeInTheDocument();
  });

  it("opens the Cloud card for a missing API key", async () => {
    mock.settings = { ...mock.settings, current_model: "soniox", current_model_engine: "soniox" };
    mock.readiness = { ...mock.readiness, canRecord: false, selectedModelAvailable: false };
    const onNavigate = vi.fn(); const onSourceFilterChange = vi.fn();
    render(<HistoryNotices onNavigate={onNavigate} onSourceFilterChange={onSourceFilterChange} />);
    await userEvent.setup().click(screen.getByRole("button", { name: /Needs an API key/ }));
    expect(onSourceFilterChange).toHaveBeenCalledWith("cloud");
    expect(onNavigate).toHaveBeenCalledWith("transcription");
  });

  it("asks for Accessibility on macOS only", () => {
    mock.readiness = { ...mock.readiness, hasAccessibilityPermission: false };
    const { unmount } = render(<HistoryNotices />);
    expect(screen.getByText("Accessibility access needed")).toBeInTheDocument();
    unmount();
    mock.mac = false;
    render(<HistoryNotices />);
    expect(screen.queryByText("Accessibility access needed")).not.toBeInTheDocument();
  });

  it("shows nothing when nothing needs the user", () => {
    render(<HistoryNotices />);
    expect(screen.queryByRole("region", { name: "Needs you" })).not.toBeInTheDocument();
  });

  it("shows only the top row until the rest are asked for, kept audio first", async () => {
    mock.kept = Array.from({ length: 20 }, (_, index) => ({ id: `k${index}`, engine_short: "Soniox", alt_engine_short: null, alt_engine_id: null, remaining_ms: 540_000, busy: false }));
    mock.readiness = { ...mock.readiness, hasAccessibilityPermission: false };
    const user = userEvent.setup();
    render(<HistoryNotices />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getAllByRole("listitem")).toHaveLength(1);
    await user.click(within(section).getByRole("button", { name: "+20 more" }));
    expect(within(section).getAllByRole("listitem")).toHaveLength(21);
    expect(within(section).getByRole("list")).toHaveClass("max-h-56", "overflow-y-auto");
    await user.click(within(section).getByRole("button", { name: "Show less" }));
    expect(within(section).getAllByRole("listitem")).toHaveLength(1);
  });

  it("warns about an ending trial and opens License", async () => {
    mock.license = { status: "trial", trial_days_left: 1 };
    const onNavigateSettingsPane = vi.fn();
    render(<HistoryNotices onNavigateSettingsPane={onNavigateSettingsPane} />);
    expect(screen.getByText("Your trial ends tomorrow")).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: /^See pricing/ }));
    expect(onNavigateSettingsPane).toHaveBeenCalledWith("license");
  });

  it("offers Retry for a kept recording and refreshes afterwards", async () => {
    mock.kept = [{ id: "k1", engine_short: "Soniox", alt_engine_short: "Parakeet v3", alt_engine_id: "parakeet-tdt-0.6b-v3", remaining_ms: 540_000, busy: false }];
    render(<HistoryNotices />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getByText("A recording was kept")).toBeInTheDocument();
    expect(within(section).getByText(/Audio kept for 9 more minutes/)).toBeInTheDocument();
    await userEvent.setup().click(within(section).getByRole("button", { name: /Retry/ }));
    expect(invoke).toHaveBeenCalledWith("retry_kept_dictation", { id: "k1", engine: "parakeet-tdt-0.6b-v3" });
    await waitFor(() => expect(mock.refreshKept).toHaveBeenCalled());
  });

  it("offers Discard even with saving Never, live preview and Parakeet v3", async () => {
    mock.settings.save_recordings = false;
    mock.kept = [{ id: "k1", engine_short: "Parakeet v3", alt_engine_short: null, alt_engine_id: null, remaining_ms: 540_000, busy: false }];
    render(<HistoryNotices />);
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
    render(<><HistoryNotices /><Toaster /></>);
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

  it("keeps no-speech audio listed after closing its island card", async () => {
    mock.kept = [{ id: "quiet", kind: "no_speech", engine_short: "Parakeet v3", alt_engine_short: null, alt_engine_id: null, remaining_ms: 20_000, busy: false }];
    render(<HistoryNotices />);
    const section = screen.getByRole("region", { name: "Needs you" });
    expect(within(section).getByRole("button", { name: /Discard/ })).toBeEnabled();
    await userEvent.setup().click(within(section).getByRole("button", { name: /Transcribe anyway/ }));
    expect(invoke).toHaveBeenCalledWith("transcribe_anyway", { id: "quiet" });
  });

  it("shows a ready update with Install that opens the update dialog", async () => {
    mock.update = { available: { version: "2.1.0-beta.6" }, checking: false, install: "idle", restartVersion: null };
    render(<HistoryNotices />);
    expect(screen.getByText("Update ready · 2.1.0-beta.6")).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: /Install/ }));
    expect(mock.promptInstall).toHaveBeenCalledOnce();
  });

  it("disables Install while an install runs, then offers Restart", async () => {
    mock.update = { available: { version: "2.1.0-beta.6" }, checking: false, install: "installing", restartVersion: null };
    const view = render(<HistoryNotices />);
    expect(screen.getByRole("button", { name: /Installing/ })).toBeDisabled();
    view.unmount();
    mock.update = { available: null, checking: false, install: "restart_pending", restartVersion: "2.1.0-beta.6" };
    render(<HistoryNotices />);
    expect(screen.queryByRole("button", { name: /Install:/ })).not.toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole("button", { name: /Restart/ }));
    expect(mock.restartNow).toHaveBeenCalledOnce();
    expect(mock.promptInstall).not.toHaveBeenCalled();
  });
});

it.each([
  ["toggle", true],
  ["push_to_talk", false],
  ["hybrid", false],
] as const)("nudges towards Hold to talk in %s mode: %s", async (mode, nudged) => {
  mock.settings = { ...mock.settings, recording_mode: mode, first_week: { day: 1, last_seen: "9999-01-01", dismissed: [] } };
  const { container } = render(<HistoryNotices />);
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_effective_primary_shortcut"));
  await act(async () => {});
  expect(container.querySelector('[data-first-week-card="hold"]') !== null).toBe(nudged);
});
