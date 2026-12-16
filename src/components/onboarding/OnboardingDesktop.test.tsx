import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LicenseStatus, ModelInfo } from "@/types";
import { OnboardingDesktop } from "./OnboardingDesktop";
import type { OnboardingDesktopProps } from "./onboardingTypes";

const {
  invokeMock,
  checkShortcutMock,
  updateSettingsMock,
  adoptSavedMock,
  onCompleteMock,
  onCompletionStartMock,
  onCompletionErrorMock,
  eventListeners,
  modelManagement,
  settingsState,
  settingsView,
} = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  checkShortcutMock: vi.fn(),
  updateSettingsMock: vi.fn(),
  adoptSavedMock: vi.fn(),
  onCompleteMock: vi.fn(),
  onCompletionStartMock: vi.fn(),
  onCompletionErrorMock: vi.fn(),
  eventListeners: new Map<string, Set<(event: { payload: unknown }) => void>>(),
  settingsState: {
    hotkey: "CommandOrControl+Shift+Space",
    current_model: "base.en",
    current_model_engine: "whisper",
    speech_language: "en",
    onboarding_completed: false,
  },
  settingsView: { current: null as null | Record<string, unknown> },
  modelManagement: {
    models: {
      "base.en": {
        name: "base.en",
        display_name: "Base English",
        size: 74,
        url: "",
        sha256: "",
        downloaded: true,
        speed_score: 7,
        accuracy_score: 5,
        recommended: false,
        engine: "whisper",
        kind: "local",
        requires_setup: false,
      },
    } as Record<string, ModelInfo>,
    modelOrder: ["base.en"],
    downloadProgress: {} as Record<string, number>,
    verifyingModels: new Set<string>(),
    loadModels: vi.fn(),
    downloadModel: vi.fn(),
    cancelDownload: vi.fn(),
    deleteModel: vi.fn(),
    sortedModels: [],
    isLoading: false,
  },
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: settingsView.current,
    updateSettings: updateSettingsMock,
    adoptSaved: adoptSavedMock,
  }),
}));

const permissionState = vi.hoisted(() => ({
  microphone: "granted" as string,
  accessibility: true,
  requestMicrophone: vi.fn(),
}));

vi.mock("@/hooks/useMicrophonePermission", () => ({
  useMicrophonePermission: () => ({
    hasPermission: permissionState.microphone === "granted",
    permissionStatus: permissionState.microphone,
    checkPermission: vi.fn().mockResolvedValue(permissionState.microphone === "granted"),
    requestPermission: permissionState.requestMicrophone,
  }),
}));

vi.mock("@/hooks/useAccessibilityPermission", () => ({
  useAccessibilityPermission: () => ({
    hasPermission: permissionState.accessibility,
    checkPermission: vi.fn().mockResolvedValue(permissionState.accessibility),
    requestPermission: vi.fn().mockResolvedValue(permissionState.accessibility),
  }),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) =>
    args[0] === "check_recording_shortcut" ? checkShortcutMock(args[1]) : invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (event: { payload: unknown }) => void) => {
    const handlers = eventListeners.get(event) ?? new Set();
    handlers.add(handler);
    eventListeners.set(event, handlers);
    return Promise.resolve(() => handlers.delete(handler));
  }),
  emit: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("@/components/sections/ReportProblemSection", () => ({
  ReportProblemSection: () => <p>Report a problem form</p>,
}));

const shellOpen = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@tauri-apps/plugin-shell", () => ({ open: shellOpen }));

const platformMock = vi.hoisted(() => ({ isMacOS: true, isWindows: false, isLinux: false }));
vi.mock("@/lib/platform", () => platformMock);

const licensed: LicenseStatus = { status: "licensed", license_type: "pro" };
const BUILTIN_READY = { will_run: true, own_provider_ready: false, own_provider_enabled: false, builtin_enabled: true, builtin: "ready" };
let polishStatus: Record<string, unknown> = BUILTIN_READY;

const renderOnboarding = (props: Partial<OnboardingDesktopProps> = {}) =>
  render(
    <OnboardingDesktop
      onCompletionStart={onCompletionStartMock}
      onCompletionError={onCompletionErrorMock}
      onComplete={onCompleteMock}
      licenseStatus={licensed}
      modelManagement={modelManagement as never}
      {...props}
    />,
  );

type User = ReturnType<typeof userEvent.setup>;

const openSource = async (user: User) => {
  await user.click(await screen.findByRole("button", { name: /^get started$/i }));
  await screen.findByRole("heading", { name: /where should your voice become text/i });
};

const ENGINE_HEADING = /^(choose a model for this (mac|pc)|choose a cloud provider|use another computer on your network)$/i;

// Where → language → engine.
const throughLanguage = async (user: User) => {
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await screen.findByRole("heading", { name: "Which language do you speak?" });
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await screen.findByRole("heading", { name: ENGINE_HEADING });
};

const openEngine = async (user: User) => {
  await openSource(user);
  await throughLanguage(user);
};

const pickSource = async (user: User, name: RegExp) => {
  await user.click(screen.getByRole("radio", { name }));
  await throughLanguage(user);
};

const toShortcut = async (user: User) => {
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await screen.findByRole("heading", { name: "Your shortcut" });
};

const reachSetup = async (user: User) => {
  await openEngine(user);
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await screen.findByRole("heading", { name: /let voicetypr hear you|can voicetypr hear you/i });
};

// From the shortcut page to the Polish switch.
const toPolish = async (user: User) => {
  await screen.findByRole("heading", { name: "Your shortcut" });
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await screen.findByRole("heading", { name: "Let AI tidy your words" });
};

// From the shortcut page through the Polish switch, as it stands, to the first try.
const skipUse = async (user: User) => {
  await toPolish(user);
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
};

const reachPolish = async (user: User) => {
  await reachSetup(user);
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await toPolish(user);
};

// From the first try, without dictating, to the fork's "Done for now".
const unmockedCommands: string[] = [];
/** What setup's native commands answer in these tests; any other command is recorded and fails the test. */
const nativeAnswer = (command: string, args?: unknown): Promise<unknown> => {
  switch (command) {
    case "set_primary_recording_shortcut": {
      const request = (args as { request?: { kind: string; value: string; mode: "hold" | "toggle" } } | undefined)?.request;
      return Promise.resolve({ binding: null, hotkey: request?.kind === "combo" ? request.value : null, mode: request?.mode ?? "toggle" });
    }
    case "discover_remote_servers":
    case "list_remote_servers":
    case "get_audio_devices":
      return Promise.resolve([]);
    case "get_active_remote_server":
      return Promise.resolve(null);
    case "apply_dictation_place":
      return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
    case "set_active_remote_server":
      return Promise.resolve(true);
    case "polish_status":
      return Promise.resolve(polishStatus);
    case "get_shortcut_settings":
      return Promise.resolve({ bindings: [] });
    case "get_onboarding_try":
      return Promise.resolve({ kind: "tries", left: 10 });
    case "get_telemetry_status":
      return Promise.resolve(null);
    case "probe_remote_identity":
      return Promise.resolve("a".repeat(64));
    case "get_local_machine_id":
      return Promise.resolve("this-mac");
    case "get_current_audio_device":
      return Promise.resolve("MacBook Pro Microphone");
    case "island_quick_options":
      return Promise.resolve({ mic: { options: [{ id: "microphone_default", label: "System default", disabled: false, checked: true }] } });
    case "get_effective_primary_shortcut":
      return Promise.resolve({ binding: null, hotkey: settingsState.hotkey || null, mode: "toggle" });
    case "validate_stt_key":
    case "keyring_set":
    case "arm_onboarding_try":
    case "set_hotkey_capture":
    case "cancel_onboarding_try":
    case "start_microphone_test":
    case "stop_microphone_test":
    case "set_audio_device":
    case "update_enhancement_options":
    case "set_telemetry_consent":
    case "record_onboarding_completed":
    case "open_microphone_settings":
    case "open_accessibility_settings":
      return Promise.resolve(null);
    default:
      unmockedCommands.push(command);
      return Promise.reject(new Error(`No test answers the native command "${command}"`));
  }
};

const pastTry = async (user: User) => {
  await user.click(await screen.findByRole("button", { name: /skip for now/i }));
  await screen.findByRole("heading", { name: "That’s the essentials" });
  await user.click(screen.getByRole("button", { name: /^done for now/i }));
};

const finishSetup = async (user: User) => {
  await reachSetup(user);
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
  await skipUse(user);
  await pastTry(user);
};

beforeEach(() => {
  vi.clearAllMocks();
  checkShortcutMock.mockImplementation(() => Promise.resolve({ ok: true }));
  localStorage.clear();
  Object.assign(permissionState, { microphone: "granted", accessibility: true });
  permissionState.requestMicrophone.mockResolvedValue(true);
  Object.assign(platformMock, { isMacOS: true, isWindows: false, isLinux: false });
  eventListeners.clear();
  Object.assign(settingsState, {
    hotkey: "CommandOrControl+Shift+Space",
    current_model: "base.en",
    current_model_engine: "whisper",
    speech_language: "en",
    onboarding_completed: false,
    // A fresh install: Rust turns built-in Polish on at startup.
    builtin_polish_enabled: true,
  });
  polishStatus = BUILTIN_READY;
  settingsView.current = settingsState;
  delete (settingsState as Record<string, unknown>).transcription_acceleration;
  delete (settingsState as Record<string, unknown>).recording_mode;
  modelManagement.models = {
    "base.en": {
      name: "base.en",
      display_name: "Base English",
      size: 74,
      url: "",
      sha256: "",
      downloaded: true,
      speed_score: 7,
      accuracy_score: 5,
      recommended: false,
      engine: "whisper",
      kind: "local",
      requires_setup: false,
    },
  };
  modelManagement.loadModels.mockReset();
  modelManagement.loadModels.mockResolvedValue(undefined);
  modelManagement.modelOrder = ["base.en"];
  modelManagement.downloadProgress = {};
  updateSettingsMock.mockImplementation((updates: Partial<typeof settingsState>) => {
    Object.assign(settingsState, updates);
    return Promise.resolve();
  });
  invokeMock.mockImplementation(nativeAnswer);
});

afterEach(() => {
  cleanup();
  // A native command no test answers fails here, instead of quietly stalling a step on a made-up null.
  expect(unmockedCommands.splice(0)).toEqual([]);
});

// Setup saves the shortcut in one native write, keys, rows and mode together.
const primaryWrite = (kind: "combo" | "bare_modifier", value: string, mode: "hold" | "toggle") =>
  ["set_primary_recording_shortcut", { request: { kind, value, mode } }] as const;

describe("OnboardingDesktop", () => {
  describe("a failed save never dead-ends a step", () => {
    const failWhen = (fail: (command: string, args?: { request?: { value?: string } }) => unknown) => {
      const base = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((command: string, args?: { request?: { value?: string } }) => {
        const error = fail(command, args);
        return error ? Promise.reject(error) : base?.(command, args);
      });
    };

    it("names a refused shortcut and offers the default or a report", async () => {
      failWhen((command, args) =>
        command === "set_primary_recording_shortcut" && args?.request?.value === "CommandOrControl+K"
          ? "Invalid key combination: Single-key shortcuts must be a function key (F1-F24), a numpad key, or a navigation key"
          : null,
      );
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      expect(screen.getAllByRole("button", { name: /report a problem/i })).toHaveLength(1);
      await user.click(screen.getByRole("button", { name: /^Change$/ }));
      await user.click(screen.getByTitle("Change hotkey"));
      fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
      fireEvent.keyUp(window, { key: "k", code: "KeyK", metaKey: true });
      await user.click(screen.getByTitle("Save hotkey"));
      await user.click(screen.getAllByRole("button", { name: /save hotkey/i }).slice(-1)[0]);

      const notice = (await screen.findByText(/^Voicetypr can’t use that key as a shortcut\. Your shortcut wasn’t changed: Voicetypr still records with .+\.$/)).closest<HTMLElement>("[role=alert]");
      expect(notice).not.toBeNull();
      expect(within(notice!).queryByRole("button", { name: /report a problem/i })).not.toBeInTheDocument();
      expect(screen.getAllByRole("button", { name: /report a problem/i })).toHaveLength(1);
      expect(screen.queryByText(/failed to continue onboarding/i)).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /report a problem/i }));
      expect(await screen.findByText("Report a problem form")).toBeInTheDocument();
      await user.keyboard("{Escape}");

      await user.click(screen.getByRole("button", { name: /^use /i }));
      await screen.findByRole("heading", { name: "Let AI tidy your words" });
      expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "toggle"));
    });

    it("the default offered after a refused shortcut keeps Hold to talk", async () => {
      Object.assign(settingsState, { recording_mode: "push_to_talk" });
      failWhen((command, args) =>
        command === "set_primary_recording_shortcut" && args?.request?.value === "CommandOrControl+K" ? "Recording shortcut refused" : null,
      );
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      await user.click(screen.getByRole("button", { name: /^Change$/ }));
      await user.click(screen.getByTitle("Change hotkey"));
      fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
      fireEvent.keyUp(window, { key: "k", code: "KeyK", metaKey: true });
      await user.click(screen.getByTitle("Save hotkey"));
      await user.click(screen.getAllByRole("button", { name: /save hotkey/i }).slice(-1)[0]);
      await screen.findByRole("alert");

      await user.click(screen.getByRole("button", { name: /^use /i }));
      await screen.findByRole("heading", { name: "Let AI tidy your words" });
      expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "hold"));
      expect(invokeMock).not.toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "toggle"));
    });

    it("names the problem when leaving the engine step fails", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await openEngine(user);
      failWhen((command) => (command === "set_active_remote_server" ? "Failed to save remote settings" : null));
      await user.click(screen.getByRole("button", { name: /^continue$/i }));

      expect(await screen.findByText("Voicetypr couldn’t set up where dictation runs.")).toBeInTheDocument();
      expect(screen.queryByText(/failed to continue onboarding/i)).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /report a problem/i })).toBeInTheDocument();
    });

    it("does not offer to open Voicetypr while the privacy choice is unsaved", async () => {
      const onOpenAnyway = vi.fn();
      const user = userEvent.setup();
      renderOnboarding({ onOpenAnyway });
      await finishSetup(user);
      await screen.findByRole("heading", { name: /welcome back/i });

      failWhen((command) => (command === "set_telemetry_consent" ? "consent store unavailable" : null));
      await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

      expect(await screen.findByText("Voicetypr couldn’t save your privacy choice.")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /open voicetypr anyway/i })).not.toBeInTheDocument();
      expect(onOpenAnyway).not.toHaveBeenCalled();
    });

    it("lets the user open Voicetypr when finishing cannot be saved", async () => {
      const onOpenAnyway = vi.fn();
      const user = userEvent.setup();
      renderOnboarding({ onOpenAnyway });
      await finishSetup(user);
      await screen.findByRole("heading", { name: /welcome back/i });

      updateSettingsMock.mockRejectedValueOnce("Failed to save settings: disk full");
      await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

      expect(await screen.findByText("Voicetypr couldn’t save that setup is finished.")).toBeInTheDocument();
      expect(onCompleteMock).not.toHaveBeenCalled();
      const consent = screen.getByRole("checkbox", { name: /share anonymous crash reports and usage numbers/i });
      const changedTo = !(consent as HTMLInputElement).checked;
      await user.click(consent);
      await user.click(screen.getByRole("button", { name: /open voicetypr anyway/i }));
      await waitFor(() => expect(onOpenAnyway).toHaveBeenCalledTimes(1));
      expect(invokeMock).toHaveBeenLastCalledWith("set_telemetry_consent", { enabled: changedTo });
    });
  });

  it("saves the hotkey and reaches the end without a trial step for a licensed device", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await finishSetup(user);

    await screen.findByRole("heading", { name: /welcome back/i });
    // The saved combo is kept as it is; only the missing saved mode is written.
    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
    expect(updateSettingsMock).toHaveBeenCalledWith({ recording_mode: "toggle" });

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    expect(updateSettingsMock).toHaveBeenCalledWith(
      { onboarding_completed: true },
      { publishAfterSave: true },
    );
    expect(onCompleteMock).toHaveBeenCalledTimes(1);
    expect(onCompleteMock).toHaveBeenCalledWith(undefined);
  });

  it("keeps a saved combo over a stale onboarding hold binding without rewriting bindings", async () => {
    const user = userEvent.setup();
    const userBinding = {
      id: "user-custom",
      action: "copy_last_transcription",
      shortcut: "CommandOrControl+Shift+C",
      trigger: "pressed",
      enabled: true,
      allow_risky_combo: false,
      trigger_kind: "combo",
      modifier: null,
    };
    const onboardingHold = {
      id: "onboarding-primary-hold",
      action: "hold_to_record",
      shortcut: "",
      trigger: "hold",
      enabled: true,
      allow_risky_combo: false,
      trigger_kind: "modifier_hold",
      modifier: { modifier: "alt", side: "right" },
    };
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "get_active_remote_server":
          return Promise.resolve(null);
        case "apply_dictation_place":
          return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
        case "set_active_remote_server":
          return Promise.resolve(true);
        case "get_shortcut_settings":
          return Promise.resolve({ bindings: [userBinding, onboardingHold] });
        case "get_audio_devices":
          return Promise.resolve([]);
        default:
          return nativeAnswer(command);
      }
    });
    renderOnboarding();

    await finishSetup(user);

    await screen.findByRole("heading", { name: /welcome back/i });

    // The combo already records, and the engine retires the stale hold row on
    // its own, so setup never rewrites the binding list.
    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
    expect(invokeMock).not.toHaveBeenCalledWith("update_shortcut_settings", expect.anything());
  });

  it("resyncs the hotkey when settings arrive after mount", async () => {
    const user = userEvent.setup();
    settingsView.current = null;
    const view = renderOnboarding();

    settingsState.hotkey = "CommandOrControl+Alt+M";
    settingsView.current = settingsState;
    view.rerender(
      <OnboardingDesktop
        onCompletionStart={onCompletionStartMock}
        onCompletionError={onCompletionErrorMock}
        onComplete={onCompleteMock}
        licenseStatus={licensed}
        modelManagement={modelManagement as never}
      />,
    );

    await finishSetup(user);

    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
    expect(updateSettingsMock).toHaveBeenCalledWith({ recording_mode: "toggle" });
  });

  it("keeps a user-edited hotkey when settings arrive later", async () => {
    const user = userEvent.setup();
    settingsView.current = null;
    const server = {
      id: "remote-1",
      name: "Studio Mac",
      host: "10.0.0.12",
      port: 47842,
      created_at: 1,
      model: "base.en",
      status: "Online",
    };
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
          return Promise.resolve([]);
        case "list_remote_servers":
          return Promise.resolve([server]);
        case "get_active_remote_server":
          return Promise.resolve(null);
        case "apply_dictation_place":
          return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
        case "check_remote_server_status":
          return Promise.resolve(server);
        case "set_active_remote_server":
          return Promise.resolve(true);
        case "get_audio_devices":
          return Promise.resolve([]);
        default:
          return nativeAnswer(command);
      }
    });
    const view = renderOnboarding();

    await openSource(user);
    await pickSource(user, /another computer/i);
    await user.click(await screen.findByRole("button", { name: /^use$/i }));
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: /let voicetypr hear you/i });
    await toShortcut(user);

    await user.click(await screen.findByRole("button", { name: /^Change$/ }));
    await user.click(screen.getByTitle("Change hotkey"));
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    fireEvent.keyUp(window, { key: "k", code: "KeyK", metaKey: true });
    await user.click(screen.getByTitle("Save hotkey"));

    settingsState.hotkey = "CommandOrControl+Shift+P";
    settingsView.current = settingsState;
    view.rerender(
      <OnboardingDesktop
        onCompletionStart={onCompletionStartMock}
        onCompletionError={onCompletionErrorMock}
        onComplete={onCompleteMock}
        modelManagement={modelManagement as never}
      />,
    );

    await user.click(screen.getByRole("button", { name: /save hotkey/i }));
    expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "CommandOrControl+K", "toggle"));
  });

  it("restores an existing bare-modifier hotkey when onboarding is rerun", async () => {
    const user = userEvent.setup();
    settingsState.hotkey = "";
    const existingHold = {
      id: "onboarding-primary-hold",
      action: "hold_to_record",
      shortcut: "",
      trigger: "hold",
      enabled: true,
      allow_risky_combo: false,
      trigger_kind: "modifier_hold",
      modifier: { modifier: "alt", side: "right" },
    };
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "get_active_remote_server":
          return Promise.resolve(null);
        case "apply_dictation_place":
          return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
        case "get_shortcut_settings":
          return Promise.resolve({ bindings: [existingHold] });
        case "set_active_remote_server":
          return Promise.resolve(true);
        case "get_audio_devices":
          return Promise.resolve([]);
        default:
          return nativeAnswer(command);
      }
    });

    renderOnboarding();
    await finishSetup(user);

    // The saved modifier is kept as it is, and its stale saved mode is brought in line.
    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
    expect(updateSettingsMock).toHaveBeenCalledWith({ recording_mode: "push_to_talk" });
  });

  it("lets an upgrading user continue with the lone modifier they already saved", async () => {
    const user = userEvent.setup();
    settingsState.hotkey = "";
    const existingHold = {
      id: "onboarding-primary-hold",
      action: "hold_to_record",
      shortcut: "",
      trigger: "hold",
      enabled: true,
      allow_risky_combo: false,
      trigger_kind: "modifier_hold",
      modifier: { modifier: "alt", side: "right" },
    };
    const extraTap = {
      ...existingHold,
      id: "shortcuts-tap",
      action: "toggle_recording",
      trigger: "pressed",
      trigger_kind: "isolated_tap",
      modifier: { modifier: "control", side: "left" },
    };
    checkShortcutMock.mockImplementation(() =>
      Promise.resolve({
        ok: false,
        reason: "lone_modifier_unreliable",
        message: "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.",
        suggested: "Control+Space",
      }),
    );
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
        case "get_audio_devices":
          return Promise.resolve([]);
        case "get_shortcut_settings":
          return Promise.resolve({ bindings: [extraTap, existingHold] });
        case "apply_dictation_place":
          return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
        case "set_active_remote_server":
          return Promise.resolve(true);
        case "polish_status":
          return Promise.resolve(polishStatus);
        default:
          return nativeAnswer(command);
      }
    });

    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    expect(screen.getByLabelText("Right ⌥")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));

    await screen.findByRole("heading", { name: "Let AI tidy your words" });
    expect(screen.queryByText(/Windows can miss a single key tap/)).not.toBeInTheDocument();
    expect(checkShortcutMock).not.toHaveBeenCalled();
    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
    expect(updateSettingsMock).toHaveBeenCalledWith({ recording_mode: "push_to_talk" });
  });

  it("keeps the selected local model when onboarding is rerun", async () => {
    const user = userEvent.setup();

    renderOnboarding();
    await openEngine(user);
    expect(screen.getByRole("heading", { name: "Choose a model for this Mac" })).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Base English" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(settingsState.current_model).toBe("base.en");
    expect(updateSettingsMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ current_model: expect.any(String) }),
    );
  });

  it("shows local, cloud, and remote as explicit source choices", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await openSource(user);

    expect(
      screen.getByRole("heading", { name: /where should your voice become text/i }),
    ).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: /^on this Mac/i })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("radio", { name: /^Cloud, with your key/i })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("radio", { name: /^another computer on your network/i })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "1");
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeEnabled();
    expect(updateSettingsMock).not.toHaveBeenCalledWith(
      expect.objectContaining({
        current_model: "base.en",
      }),
    );
  });

  it("does not overwrite an explicit source choice when remote restore resolves late", async () => {
    const user = userEvent.setup();
    let resolveActiveRemote!: (serverId: string | null) => void;
    const activeRemote = new Promise<string | null>((resolve) => {
      resolveActiveRemote = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "get_audio_devices") return Promise.resolve([]);
      if (command === "get_active_remote_server") return activeRemote;
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      return nativeAnswer(command);
    });

    renderOnboarding();
    await openSource(user);
    await user.click(screen.getByRole("radio", { name: /^Cloud, with your key/i }));

    await act(async () => {
      resolveActiveRemote("remote-1");
      await activeRemote;
    });

    expect(screen.getByRole("radio", { name: /^Cloud, with your key/i })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("radio", { name: /^another computer/i })).toHaveAttribute("aria-checked", "false");
  });

  it("keeps this Mac when Continue accepted it before a saved computer was read", async () => {
    const user = userEvent.setup();
    let resolveActiveRemote!: (serverId: string | null) => void;
    const activeRemote = new Promise<string | null>((resolve) => {
      resolveActiveRemote = resolve;
    });
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_active_remote_server" ? activeRemote : base?.(command, ...rest));

    renderOnboarding();
    await openSource(user);
    expect(screen.getByRole("radio", { name: /^on this Mac/i })).toHaveAttribute("aria-checked", "true");
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: "Which language do you speak?" });
    await act(async () => {
      resolveActiveRemote("remote-1");
      await activeRemote;
    });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByRole("heading", { name: /choose a model for this mac/i })).toBeInTheDocument();
  });

  it("does not overwrite a selected model when remote restore resolves late", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    let resolveActiveRemote!: (serverId: string | null) => void;
    const activeRemote = new Promise<string | null>((resolve) => {
      resolveActiveRemote = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "get_audio_devices") return Promise.resolve([]);
      if (command === "get_active_remote_server") return activeRemote;
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      return nativeAnswer(command);
    });

    renderOnboarding();
    await openEngine(user);
    await user.click(await screen.findByRole("radio", { name: "Base English" }));

    await act(async () => {
      resolveActiveRemote("remote-1");
      await activeRemote;
    });

    expect(screen.getByRole("heading", { name: "Choose a model for this Mac" })).toBeInTheDocument();
    expect(updateSettingsMock).toHaveBeenCalledWith({
      current_model: "base.en",
      current_model_engine: "whisper",
    });
  });

  it("selects the recommended ready local model when the source step continues", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    renderOnboarding();

    await openEngine(user);
    await user.click(screen.getByRole("button", { name: /^continue/i }));

    expect(updateSettingsMock).toHaveBeenCalledWith({ current_model: "base.en", current_model_engine: "whisper" });
    expect(await screen.findByRole("heading", { name: /let voicetypr hear you/i })).toBeInTheDocument();
  });

  it("Back from Where keeps the computer in use and drops the pick never continued", async () => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_active_remote_server" ? Promise.resolve("remote-1") : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await openSource(user);
    await waitFor(() => expect(screen.getByRole("radio", { name: /^another computer/i })).toHaveAttribute("aria-checked", "true"));
    await user.click(screen.getByRole("radio", { name: /^on this Mac/i }));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(screen.getByRole("button", { name: "Finish later" }));
    await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("home"));
    expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());
    expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: expect.anything() }));
  });

  it("Skip on Where keeps the computer the backend routes to, even after a radio click during the read", async () => {
    const base = invokeMock.getMockImplementation();
    let answer: (id: string | null) => void = () => {};
    const read = new Promise<string | null>((resolve) => { answer = resolve; });
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_active_remote_server" ? read : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await openSource(user);
    await user.click(screen.getByRole("radio", { name: /cloud, with your key/i }));
    await act(async () => answer("remote-1"));
    await user.click(await screen.findByRole("button", { name: /^skip for now/i }));
    await screen.findByRole("heading", { name: "Which language do you speak?" });
    expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByRole("heading", { name: "Use another computer on your network" })).toBeInTheDocument();
  });

  it("stops using the network computer as soon as Continue accepts this Mac", async () => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_active_remote_server" ? Promise.resolve("remote-1") : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await openSource(user);
    await waitFor(() => expect(screen.getByRole("radio", { name: /^another computer/i })).toHaveAttribute("aria-checked", "true"));
    await user.click(screen.getByRole("radio", { name: /^on this Mac/i }));
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: "Which language do you speak?" });
    expect(invokeMock).toHaveBeenCalledWith("apply_dictation_place", { place: "this-computer" });
    expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());
  });

  it("Continue on another computer reads and writes nothing on the way to Engine", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await openSource(user);
    await user.click(screen.getByRole("radio", { name: /^another computer/i }));
    const before = invokeMock.mock.calls.length;
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: "Which language do you speak?" });
    const sent = invokeMock.mock.calls.slice(before).map(([command]) => command);
    expect(sent).not.toContain("get_settings");
    expect(sent).not.toContain("set_active_remote_server");
    expect(updateSettingsMock).not.toHaveBeenCalled();
  });

  it("stays on Where with the reason when the native step can't end the route, never keeping a stopped cloud", async () => {
    settingsState.current_model = "soniox";
    settingsState.current_model_engine = "soniox";
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "apply_dictation_place"
        ? Promise.resolve({ failed: "end-route", peer: "remote-1", cloud: false, model: "", engine: "whisper" })
        : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await openSource(user);
    await user.click(screen.getByRole("radio", { name: /^on this Mac/i }));
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByText("Voicetypr couldn’t switch dictation away from the other computer.")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Which language do you speak?" })).toBeNull();
    // The native step stopped the cloud before failing; this window takes that as saved,
    // without saving again, so Finish later can't restore the cloud.
    expect(adoptSavedMock).toHaveBeenCalledWith({ current_model: "", current_model_engine: "whisper" });
    expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: expect.anything() }));
  });

  it("lists the models on the source step and downloads the one picked there", async () => {
    modelManagement.models["small.en"] = {
      ...modelManagement.models["base.en"],
      name: "small.en",
      display_name: "Small English",
      size: 466 * 1024 * 1024,
      downloaded: false,
      accuracy_score: 8,
      speed_score: 5,
    } as ModelInfo;
    modelManagement.modelOrder = ["base.en", "small.en"];
    const user = userEvent.setup();
    const view = renderOnboarding();
    await openEngine(user);
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Small English" })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("466 MB")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /repair|delete/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Download Small English" }));
    await waitFor(() => expect(modelManagement.downloadModel).toHaveBeenCalledWith("small.en"));
    const rerender = () => view.rerender(<OnboardingDesktop onComplete={onCompleteMock} licenseStatus={licensed} modelManagement={modelManagement as never} />);
    modelManagement.downloadProgress = { "small.en": 30 };
    rerender();
    expect(screen.getByRole("progressbar", { name: "Downloading Small English" })).toBeInTheDocument();
    expect(screen.getByText("30%")).toBeInTheDocument();
    expect(settingsState.current_model).toBe("base.en");
    modelManagement.downloadProgress = {};
    modelManagement.models["small.en"] = { ...modelManagement.models["small.en"], downloaded: true };
    rerender();
    await waitFor(() => expect(settingsState.current_model).toBe("small.en"));
  });

  it("recommends only a model that speaks the chosen language and names the one it warns about", async () => {
    settingsState.speech_language = "fr";
    localStorage.setItem("onboarding-language-chosen", "true");
    modelManagement.models["small.en"] = {
      ...modelManagement.models["base.en"],
      name: "small.en",
      display_name: "Small English",
      size: 466 * 1024 * 1024,
      downloaded: false,
      accuracy_score: 9,
      speed_score: 9,
      recommended: true,
    } as ModelInfo;
    modelManagement.models.base = {
      ...modelManagement.models["base.en"],
      name: "base",
      display_name: "Base",
      size: 142 * 1024 * 1024,
      downloaded: false,
      accuracy_score: 6,
      speed_score: 4,
      recommended: true,
    } as ModelInfo;
    modelManagement.modelOrder = ["base.en", "small.en", "base"];
    const user = userEvent.setup();
    renderOnboarding();
    await openEngine(user);
    const [first] = screen.getAllByRole("radio");
    expect(first).toHaveAccessibleName("Base");
    expect(first).toHaveTextContent("Recommended");
    expect(screen.getByRole("radio", { name: "Small English" })).not.toHaveTextContent("Recommended");
    expect(screen.getByRole("radio", { name: "Small English" })).toHaveTextContent("not your language");
    await user.click(screen.getByRole("button", { name: "Download Small English" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Small English doesn't support your chosen language.");
  });

  it("lets a cloud choice stand when a model picked earlier finishes downloading", async () => {
    modelManagement.models["small.en"] = {
      ...modelManagement.models["base.en"],
      name: "small.en",
      display_name: "Small English",
      downloaded: false,
    } as ModelInfo;
    modelManagement.modelOrder = ["base.en", "small.en"];
    const user = userEvent.setup();
    const view = renderOnboarding();
    await openEngine(user);
    await user.click(screen.getByRole("button", { name: "Download Small English" }));
    await waitFor(() => expect(modelManagement.downloadModel).toHaveBeenCalledWith("small.en"));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(await screen.findByRole("button", { name: /^back$/i }));
    await user.click(await screen.findByRole("radio", { name: /^Cloud, with your key/i }));
    modelManagement.models["small.en"] = { ...modelManagement.models["small.en"], downloaded: true };
    view.rerender(<OnboardingDesktop onComplete={onCompleteMock} licenseStatus={licensed} modelManagement={modelManagement as never} />);
    await act(async () => {});
    expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: "small.en" }));
  });

  it("keeps Continue off with no computer on the network and offers to add one by address", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    renderOnboarding();

    await openSource(user);
    await pickSource(user, /^another computer/i);

    expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Add a server by address" }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
  });

  it("allows an online remote Voicetypr source without a local model", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    modelManagement.models = {} as Record<string, ModelInfo>;
    modelManagement.modelOrder = [];

    invokeMock.mockImplementation((command: string, args?: { serverId?: string }) => {
      switch (command) {
        case "discover_remote_servers":
          return Promise.resolve([]);
        case "list_remote_servers":
          return Promise.resolve([
            {
              id: "remote-1",
              name: "Studio Mac",
              host: "10.0.0.12",
              port: 47842,
              created_at: 1,
              model: "parakeet-tdt-0.6b-v2",
              status: "Online",
            },
          ]);
        case "get_active_remote_server":
          return Promise.resolve(null);
        case "apply_dictation_place":
          return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
        case "check_remote_server_status":
          return Promise.resolve({
            id: args?.serverId ?? "remote-1",
            name: "Studio Mac",
            host: "10.0.0.12",
            port: 47842,
            created_at: 1,
            model: "parakeet-tdt-0.6b-v2",
            status: "Online",
          });
        case "set_active_remote_server":
          return Promise.resolve(true);
        case "get_audio_devices":
          return Promise.resolve([]);
        default:
          return nativeAnswer(command);
      }
    });

    renderOnboarding();

    await openSource(user);
    await pickSource(user, /^another computer/i);
    expect(screen.getByText(/use only on a trusted network/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();

    await user.click(await screen.findByRole("button", { name: /^use$/i }));

    expect(invokeMock).toHaveBeenCalledWith("set_active_remote_server", {
      serverId: "remote-1",
    });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByRole("heading", { name: /let voicetypr hear you/i })).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
  });

  const peer = (id: string, name: string) => ({
    id, name, host: `10.0.0.${id.length}`, port: 47842, created_at: 1, model: "parakeet-tdt-0.6b-v2", status: "Online",
  });
  const deferred = () => {
    let resolve: (value: unknown) => void = () => {};
    const promise = new Promise((done) => { resolve = done; });
    return { promise, resolve };
  };
  const routeCalls = () => invokeMock.mock.calls.filter(([command]) => command === "set_active_remote_server").map(([, args]) => args);

  it("waits for every computer still being selected and ends on the newest one", async () => {
    const user = userEvent.setup();
    const slow: Record<string, ReturnType<typeof deferred>> = { a: deferred(), b: deferred() };
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: { serverId?: string | null }) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "list_remote_servers") return Promise.resolve([peer("a", "Studio Mac"), peer("b", "Office Mac")]);
      if (command === "check_remote_server_status") return Promise.resolve(peer(args?.serverId ?? "a", args?.serverId === "b" ? "Office Mac" : "Studio Mac"));
      if (command === "set_active_remote_server" && args?.serverId) return slow[args.serverId].promise;
      return base?.(command, args);
    });
    renderOnboarding();
    await openSource(user);
    await pickSource(user, /^another computer/i);
    const [useA, useB] = await screen.findAllByRole("button", { name: /^use$/i });
    await user.click(useA);
    await user.click(useB);
    // B is only sent once A has answered.
    expect(routeCalls().filter((args) => (args as { serverId: string | null }).serverId)).toEqual([{ serverId: "a" }]);
    await act(async () => slow.a.resolve(true));
    expect(screen.getByRole("button", { name: /^back$/i })).toBeDisabled();
    await act(async () => slow.b.resolve(true));
    await waitFor(() => expect(screen.getByRole("button", { name: /^back$/i })).toBeEnabled());
    expect(routeCalls().slice(-1)).toEqual([{ serverId: "b" }]);
  });

  it("never switches to a computer that finishes connecting after this Mac was chosen", async () => {
    const user = userEvent.setup();
    const adding = deferred();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "discover_remote_servers") {
        return Promise.resolve([{ name: "Studio Mac", host: "10.0.0.9", port: 47842, model: "parakeet-tdt-0.6b-v2", auth_required: false, machine_id: "m-1" }]);
      }
      if (command === "add_remote_server") return adding.promise;
      return base?.(command, args);
    });
    renderOnboarding();
    await openSource(user);
    await pickSource(user, /^another computer/i);
    await user.click(await screen.findByRole("button", { name: /add a server by address/i }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText(/host address/i), "10.0.0.9");
    await user.click(within(dialog).getByRole("button", { name: /^add/i }));
    await user.click(await within(dialog).findByRole("button", { name: "Trust" }));
    await user.click(within(dialog).getByRole("button", { name: /close/i }));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(await screen.findByRole("radio", { name: /^on this Mac/i }));
    await act(async () => adding.resolve(peer("late", "Studio Mac")));
    expect(screen.getByRole("radio", { name: /^on this Mac/i })).toHaveAttribute("aria-checked", "true");
    expect(routeCalls()).not.toContainEqual({ serverId: "late" });
  });

  it("holds Back until a failed selection has put the computer in use back", async () => {
    const user = userEvent.setup();
    const slow: Record<string, ReturnType<typeof deferred>> = { a: deferred(), x: deferred() };
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: { serverId?: string | null }) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "list_remote_servers") return Promise.resolve([peer("x", "Home Mac"), peer("a", "Studio Mac"), peer("b", "Office Mac")]);
      if (command === "get_active_remote_server") return Promise.resolve("x");
      if (command === "check_remote_server_status") return Promise.resolve(peer(args?.serverId ?? "x", "Peer"));
      if (command === "set_active_remote_server" && args?.serverId === "b") return Promise.reject(new Error("offline"));
      if (command === "set_active_remote_server" && args?.serverId) return slow[args.serverId].promise;
      return base?.(command, args);
    });
    renderOnboarding();
    await openSource(user);
    await waitFor(() => expect(screen.getByRole("radio", { name: /^another computer/i })).toHaveAttribute("aria-checked", "true"));
    await throughLanguage(user);
    const buttons = await screen.findAllByRole("button", { name: /^use$/i });
    await user.click(buttons[0]);
    await user.click(buttons[1]);
    await act(async () => slow.a.resolve(true));
    await waitFor(() => expect(routeCalls()).toContainEqual({ serverId: "x" }));
    expect(screen.getByRole("button", { name: /^back$/i })).toBeDisabled();
    await act(async () => slow.x.resolve(true));
    await waitFor(() => expect(screen.getByRole("button", { name: /^back$/i })).toBeEnabled());
  });

  it("only lists a computer whose add finishes after its dialog was dismissed", async () => {
    const user = userEvent.setup();
    const adding = deferred();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: unknown) =>
      command === "add_remote_server" ? adding.promise : base?.(command, args));
    renderOnboarding();
    await openSource(user);
    await pickSource(user, /^another computer/i);
    await user.click(await screen.findByRole("button", { name: /add a server by address/i }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText(/host address/i), "10.0.0.9");
    await user.click(within(dialog).getByRole("button", { name: /^add/i }));
    await user.click(await within(dialog).findByRole("button", { name: "Trust" }));
    await user.click(within(dialog).getByRole("button", { name: /close/i }));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await act(async () => adding.resolve(peer("late", "Studio Mac")));
    await user.click(await screen.findByRole("radio", { name: /^on this Mac/i }));
    expect(screen.getByRole("radio", { name: /^on this Mac/i })).toHaveAttribute("aria-checked", "true");
    expect(routeCalls()).not.toContainEqual({ serverId: "late" });
  });

  it("requires trust before adding a computer found on the network", async () => {
    const user = userEvent.setup();
    const adding = deferred();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "discover_remote_servers") {
        return Promise.resolve([{ name: "Studio Mac", host: "10.0.0.9", port: 47842, model: "parakeet-tdt-0.6b-v2", auth_required: false, machine_id: "m-1" }]);
      }
      if (command === "add_remote_server") return adding.promise;
      return base?.(command, args);
    });
    renderOnboarding();
    await openSource(user);
    await pickSource(user, /^another computer/i);
    await user.click(await screen.findByRole("button", { name: /use this computer/i }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^add/i }));
    expect(invokeMock).not.toHaveBeenCalledWith("add_remote_server", expect.anything());
    await user.click(await within(dialog).findByRole("button", { name: "Trust" }));
    expect(within(dialog).getByText(/adding\.\.\./i)).toBeInTheDocument();
    await act(async () => adding.resolve(peer("found", "Studio Mac")));
    await waitFor(() => expect(routeCalls()).toContainEqual({ serverId: "found" }));
    await waitFor(() => expect(screen.getByRole("button", { name: /^back$/i })).toBeEnabled());
  });

  it("connects a cloud provider during onboarding", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    settingsState.current_model_engine = "whisper";
    modelManagement.models = {
      soniox: {
        name: "soniox",
        display_name: "Soniox",
        size: 0,
        url: "",
        sha256: "",
        downloaded: false,
        speed_score: 9,
        accuracy_score: 9,
        recommended: false,
        engine: "soniox",
        kind: "cloud",
        requires_setup: true,
      },
    };
    modelManagement.modelOrder = ["soniox"];
    modelManagement.loadModels.mockImplementation(async () => {
      modelManagement.models.soniox.downloaded = true;
      modelManagement.models.soniox.requires_setup = false;
    });

    renderOnboarding();
    await openSource(user);
    await pickSource(user, /^Cloud, with your key/i);
    expect(screen.getByText(/your audio goes to the provider you pick/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
    for (const provider of ["Soniox", "Deepgram", "OpenAI", "Groq", "Cohere"]) {
      expect(screen.getByText(provider)).toBeInTheDocument();
    }
    await user.click(screen.getByRole("button", { name: "Add API key for Soniox" }));
    await user.type(screen.getByPlaceholderText("Enter your Soniox API key"), "test-cloud-key");
    await user.click(screen.getByRole("button", { name: /save api key/i }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("validate_stt_key", {
        provider: "soniox",
        apiKey: "test-cloud-key",
      });
      expect(updateSettingsMock).toHaveBeenCalledWith({
        current_model: "soniox",
        current_model_engine: "soniox",
      });
    });
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeEnabled();
  });

  it("Windows GPU toggle ON→OFF persists 'cpu' (default state: acceleration undefined → switch ON)", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    modelManagement.models["base.en"].gpu_controls_available = true;
    // settingsState.transcription_acceleration is undefined → switch resolves to ON
    const user = userEvent.setup();
    renderOnboarding();

    await openEngine(user);

    const gpuSwitch = screen.getByRole("switch", { name: /use gpu acceleration/i });
    expect(gpuSwitch).toBeInTheDocument();
    expect(gpuSwitch).toHaveAttribute("aria-checked", "true");

    await user.click(gpuSwitch);
    expect(updateSettingsMock).toHaveBeenCalledWith({ transcription_acceleration: "cpu" });
  });

  it("Windows GPU toggle OFF→ON persists 'auto' (prior state: acceleration 'cpu' → switch OFF)", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    modelManagement.models["base.en"].gpu_controls_available = true;
    (settingsState as Record<string, unknown>).transcription_acceleration = "cpu";
    const user = userEvent.setup();
    renderOnboarding();

    await openEngine(user);

    const gpuSwitch = screen.getByRole("switch", { name: /use gpu acceleration/i });
    expect(gpuSwitch).toHaveAttribute("aria-checked", "false");

    await user.click(gpuSwitch);
    expect(updateSettingsMock).toHaveBeenCalledWith({ transcription_acceleration: "auto" });
  });

  it("hides GPU acceleration for backend-reported Windows ONNX Parakeet", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    modelManagement.models["base.en"] = {
      ...modelManagement.models["base.en"],
      engine: "parakeet",
      runtime: "onnx",
      gpu_controls_available: false,
    };
    const user = userEvent.setup();
    renderOnboarding();
    await openEngine(user);
    expect(screen.queryByRole("switch", { name: /use gpu acceleration/i })).not.toBeInTheDocument();
  });

  it("does not show the GPU toggle on macOS", async () => {
    // platformMock defaults to isMacOS:true, isWindows:false (reset by beforeEach)
    const user = userEvent.setup();
    renderOnboarding();

    // Navigate through macOS flow to readiness (welcome→source→permissions→readiness)
    await openSource(user);

    expect(screen.queryByText(/use gpu acceleration/i)).not.toBeInTheDocument();
  });

  it("saves isolated_tap binding when bare modifier captured with Hold to talk OFF", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    await user.click(screen.getByRole("button", { name: /^Change$/ }));
    await user.click(screen.getByTitle("Change hotkey"));

    // Wait until the keydown listener has captured the bare modifier.
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());
    await user.click(screen.getByTitle("Save hotkey"));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    await screen.findByRole("button", { name: /^Change$/ });
    expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("bare_modifier", "alt:right", "toggle"));
    expect(screen.getByRole("radio", { name: /^press to start, press to stop/i })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByLabelText("Right ⌥")).toBeInTheDocument();
  });

  it("saves modifier_hold binding when bare modifier captured with Hold to talk ON", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    await user.click(screen.getByRole("button", { name: /^Change$/ }));
    await user.click(screen.getByTitle("Change hotkey"));

    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());
    await user.click(screen.getByTitle("Save hotkey"));
    await user.click(screen.getByRole("switch", { name: /hold to talk/i }));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    await screen.findByRole("button", { name: /^Change$/ });
    expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("bare_modifier", "alt:right", "hold"));
    expect(screen.getByRole("radio", { name: /^hold to talk/i })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByLabelText("Right ⌥")).toBeInTheDocument();
  });

  it("keeps the working shortcut when Continue saves a refused one", async () => {
    const message = "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.";
    checkShortcutMock.mockImplementation((args: { shortcut: { kind: string } }) =>
      Promise.resolve(
        args.shortcut.kind === "lone_modifier"
          ? { ok: false, reason: "lone_modifier_unreliable", message, suggested: "Control+Space" }
          : { ok: true },
      ),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    await user.click(screen.getByRole("button", { name: /^Change$/ }));
    await user.click(screen.getByTitle("Change hotkey"));
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());
    await user.click(screen.getByTitle("Save hotkey"));

    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /save hotkey/i })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: /^back$/i }));
    await user.click(screen.getByRole("button", { name: /^continue$/i }));

    expect(await screen.findByText(`${message} Your shortcut wasn’t changed: Voicetypr still records with ⌘ + ⇧ + Space.`)).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Your shortcut" })).toBeInTheDocument();
    expect(invokeMock).not.toHaveBeenCalledWith("set_primary_recording_shortcut", expect.anything());
  });

  it("says the shortcut wasn't changed and names it when the native write refuses the new one", async () => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "set_primary_recording_shortcut" ? Promise.reject("Recording shortcut refused") : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    await user.click(screen.getByRole("button", { name: /^Change$/ }));
    await user.click(screen.getByTitle("Change hotkey"));
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());
    await user.click(screen.getByTitle("Save hotkey"));
    await user.click(screen.getAllByRole("button", { name: /save hotkey/i }).slice(-1)[0]);

    expect(
      await screen.findByText("Voicetypr couldn’t save your shortcut. Your shortcut wasn’t changed: Voicetypr still records with ⌘ + ⇧ + Space."),
    ).toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("bare_modifier", "alt:right", "toggle"));
    expect(invokeMock).not.toHaveBeenCalledWith("update_shortcut_settings", expect.anything());
    expect(screen.getByRole("heading", { name: "Your shortcut" })).toBeInTheDocument();
  });

  describe("nothing on the shortcut step changes while its save runs", () => {
    const holdNext = (held: string) => {
      let finish = () => {};
      const base = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
        command === held
          ? new Promise((resolve) => {
              finish = () => resolve(base?.(command, ...rest));
            })
          : base?.(command, ...rest),
      );
      return () => finish();
    };

    it("keeps the mode and Change locked until Continue's save settles", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      const finish = holdNext("get_shortcut_settings");

      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await waitFor(() => expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled());
      expect(screen.getByRole("radio", { name: /^hold to talk/i })).toBeDisabled();
      expect(screen.getByRole("button", { name: /^Change$/ })).toBeDisabled();
      await user.click(screen.getByRole("radio", { name: /^hold to talk/i }));
      expect(screen.getByRole("radio", { name: /^hold to talk/i })).toHaveAttribute("aria-checked", "false");

      finish();
      await screen.findByRole("heading", { name: "Let AI tidy your words" });
      expect(invokeMock).not.toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "hold"));
    });

    it("keeps the shortcut field and Hold to talk locked until Save hotkey settles", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      await user.click(screen.getByRole("button", { name: /^Change$/ }));
      await user.click(screen.getByTitle("Change hotkey"));
      fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
      fireEvent.keyUp(window, { key: "k", code: "KeyK", metaKey: true });
      await user.click(screen.getByTitle("Save hotkey"));
      const finish = holdNext("set_primary_recording_shortcut");

      await user.click(screen.getAllByRole("button", { name: /save hotkey/i }).slice(-1)[0]);
      await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "CommandOrControl+K", "toggle")));
      expect(screen.getByTitle("Change hotkey")).toBeDisabled();
      expect(screen.getByRole("switch", { name: /hold to talk/i })).toHaveAttribute("aria-disabled", "true");

      finish();
      await screen.findByRole("button", { name: /^Change$/ });
      expect(screen.getByRole("radio", { name: /^press to start, press to stop/i })).toHaveAttribute("aria-checked", "true");
    });
  });

  it("starts the sharing choice unticked and saves it on completion", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await finishSetup(user);
    await screen.findByRole("heading", { name: /welcome back/i });

    expect(screen.getByRole("checkbox", { name: /share anonymous crash reports and usage numbers/i })).not.toBeChecked();

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false });
      expect(invokeMock).toHaveBeenCalledWith("record_onboarding_completed");
    });
  });

  it("keeps a sharing choice the user already made when onboarding runs again", async () => {
    const user = userEvent.setup();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_telemetry_status"
        ? Promise.resolve({ enabled: true, available: true, consent_required: false })
        : base?.(command, ...rest),
    );
    renderOnboarding();
    await finishSetup(user);
    await screen.findByRole("heading", { name: /welcome back/i });
    expect(screen.queryByRole("checkbox", { name: /share anonymous crash reports/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Start using Voicetypr" }));
    await waitFor(() => expect(settingsState.onboarding_completed).toBe(true));
    expect(invokeMock).not.toHaveBeenCalledWith("set_telemetry_consent", expect.anything());
  });

  it("saves the opt-in during onboarding", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await finishSetup(user);
    await screen.findByRole("heading", { name: /welcome back/i });

    await user.click(screen.getByRole("checkbox", { name: /share anonymous crash reports and usage numbers/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: true });
    });
  });

  it("keeps onboarding active until the sharing choice is saved", async () => {
    const user = userEvent.setup();
    let resolveAnalytics: (() => void) | undefined;
    const analyticsPersisted = new Promise<void>((resolve) => {
      resolveAnalytics = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "set_telemetry_consent") return analyticsPersisted;
      if (command === "discover_remote_servers" || command === "list_remote_servers" || command === "get_audio_devices") {
        return Promise.resolve([]);
      }
      return nativeAnswer(command);
    });
    renderOnboarding();

    await finishSetup(user);
    await user.click(await screen.findByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false });
    });
    expect(onCompletionStartMock).toHaveBeenCalledTimes(1);
    expect(
      updateSettingsMock.mock.calls.some(([updates]) => updates?.onboarding_completed === true),
    ).toBe(false);
    expect(onCompleteMock).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeDisabled();

    resolveAnalytics?.();

    await waitFor(() => {
      expect(updateSettingsMock).toHaveBeenCalledWith(
        { onboarding_completed: true },
        { publishAfterSave: true },
      );
      expect(onCompleteMock).toHaveBeenCalledTimes(1);
    });
  });

  it("keeps onboarding recoverable when saving the sharing choice fails", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "apply_dictation_place") return Promise.resolve({ failed: null, peer: null, cloud: false, model: "base.en", engine: "whisper" });
      if (command === "set_telemetry_consent") {
        return Promise.reject(new Error("analytics consent store unavailable"));
      }
      if (command === "discover_remote_servers" || command === "list_remote_servers" || command === "get_audio_devices") {
        return Promise.resolve([]);
      }
      return nativeAnswer(command);
    });
    renderOnboarding();

    await finishSetup(user);
    await user.click(await screen.findByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(onCompletionErrorMock).toHaveBeenCalledTimes(1);
    });
    expect(invokeMock).not.toHaveBeenCalledWith("record_onboarding_completed");
    expect(onCompleteMock).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { name: /welcome back/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeEnabled();

    invokeMock.mockResolvedValue(null);
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(onCompleteMock).toHaveBeenCalledTimes(1);
    });
    expect(onCompletionStartMock).toHaveBeenCalledTimes(2);
  });

  it("keeps the sharing choice when the completion save fails and succeeds on retry", async () => {
    const user = userEvent.setup();
    let completionAttempts = 0;
    updateSettingsMock.mockImplementation(
      (updates: Partial<typeof settingsState>, options?: { publishAfterSave?: boolean }) => {
        if (updates.onboarding_completed === true) {
          expect(options).toEqual({ publishAfterSave: true });
          completionAttempts += 1;
          if (completionAttempts === 1) {
            return Promise.reject(new Error("settings store unavailable"));
          }
        }
        Object.assign(settingsState, updates);
        return Promise.resolve();
      },
    );
    renderOnboarding();

    await finishSetup(user);
    await user.click(await screen.findByRole("checkbox", { name: /share anonymous crash reports and usage numbers/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => expect(onCompletionErrorMock).toHaveBeenCalledTimes(1));
    expect(settingsState.onboarding_completed).toBe(false);
    expect(screen.getByRole("checkbox", { name: /share anonymous crash reports and usage numbers/i })).toBeChecked();

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(settingsState.onboarding_completed).toBe(true);
      expect(onCompleteMock).toHaveBeenCalledTimes(1);
    });
    expect(completionAttempts).toBe(2);
  });

  it.each(["macos", "windows"] as const)(
    "walks the promise, source, setup, Polish, first try, its result, the fork and done on %s",
    async (platform) => {
      Object.assign(platformMock, {
        isMacOS: platform === "macos",
        isWindows: platform === "windows",
      });
      const user = userEvent.setup();
      renderOnboarding();
      expect(await screen.findByRole("heading", { level: 1 })).toHaveTextContent(/Say it messy\.\s*It lands clean\./);
      expect(screen.queryByRole("progressbar", { name: "Setup progress" })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^back$/i })).not.toBeInTheDocument();
      await reachSetup(user);
      expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "4");
      expect(screen.getByRole("button", { name: /^back$/i })).toBeInTheDocument();
      if (platform === "macos") {
        expect(screen.getByRole("heading", { name: "Let Voicetypr hear you and type for you" })).toBeInTheDocument();
        expect(screen.getByRole("heading", { name: "Accessibility" })).toBeInTheDocument();
      } else {
        expect(screen.getByRole("heading", { name: "Can Voicetypr hear you?" })).toBeInTheDocument();
        expect(screen.queryByText("Accessibility")).not.toBeInTheDocument();
        expect(screen.getByRole("meter", { name: "Microphone input level" })).toBeInTheDocument();
      }
      await toShortcut(user);
      expect(screen.getByRole("radio", { name: /^press to start, press to stop/i })).toHaveAttribute("aria-checked", "true");
      expect(screen.getByRole("button", { name: /skip for now/i })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      expect(await screen.findByRole("heading", { name: "Let AI tidy your words" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      expect(await screen.findByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /skip for now/i }));
      await screen.findByRole("heading", { name: "That’s the essentials" });
      await user.click(screen.getByRole("button", { name: /^set your style and see what else it does/i }));
      await screen.findByRole("heading", { name: "What will you mostly dictate?" });
      expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "9");
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      for (let step = 0; step < 7; step++) {
        expect(await screen.findByRole("button", { name: /skip for now/i })).toBeInTheDocument();
        await user.click(screen.getByRole("button", { name: /^next$/i }));
      }
      await screen.findByRole("heading", { name: /welcome back/i });
      expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "12");
      expect(screen.queryByRole("button", { name: /^back$/i })).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Start using Voicetypr" }));
      await waitFor(() => expect(settingsState.onboarding_completed).toBe(true));
      expect(onCompleteMock).toHaveBeenCalledWith(undefined);
    },
  );

  it.each([
    ["macos", "Alt+Space", "⌥"],
    ["windows", "Control+Space", "Ctrl"],
  ] as const)("uses the platform default shortcut in the copy on %s", async (platform, hotkey, cap) => {
    Object.assign(platformMock, { isMacOS: platform === "macos", isWindows: platform === "windows" });
    settingsState.hotkey = "";
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    expect((await screen.findAllByLabelText(`${cap} + Space`)).length).toBeGreaterThan(0);
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", hotkey, "toggle")));
    await screen.findByRole("heading", { name: "Let AI tidy your words" });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByText(/Press it again when you’re done/)).toBeInTheDocument();
  });

  it.each(["macos", "windows"] as const)(
    "downloads the engine on the model step, keeps its progress in view, and blocks the first try until ready on %s",
    async (platform) => {
      Object.assign(platformMock, {
        isMacOS: platform === "macos",
        isWindows: platform === "windows",
      });
      const user = userEvent.setup();
      modelManagement.models["base.en"] = {
        ...modelManagement.models["base.en"],
        display_name: "Parakeet",
        size: 670 * 1024 * 1024,
        downloaded: false,
      };
      const view = renderOnboarding();
      const rerender = () => view.rerender(
        <OnboardingDesktop
          onComplete={onCompleteMock}
          licenseStatus={licensed}
          modelManagement={modelManagement as never}
        />,
      );
      const begin = await screen.findByRole("button", { name: /^get started/i });
      expect(modelManagement.downloadModel).not.toHaveBeenCalled();
      await user.click(begin);
      await screen.findByRole("heading", { name: /where should your voice become text/i });
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: "Which language do you speak?" });
      expect(modelManagement.downloadModel).not.toHaveBeenCalled();
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      expect(await screen.findByText("670 MB")).toBeInTheDocument();
      await waitFor(() => expect(modelManagement.downloadModel).toHaveBeenCalledWith("base.en"));
      modelManagement.downloadProgress = { "base.en": 42 };
      rerender();
      expect(screen.getByRole("progressbar", { name: "Downloading Parakeet" })).toHaveAttribute("aria-valuenow", "42");
      expect(screen.getByText("42%")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Continue while it downloads" }));
      expect(await screen.findByRole("heading", { name: /let voicetypr hear you|can voicetypr hear you/i })).toBeInTheDocument();
      expect(screen.getByText("Parakeet · 42%")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      expect(await screen.findByRole("heading", { name: "Your shortcut" })).toBeInTheDocument();
      expect(screen.getByText("Parakeet · 42%")).toBeInTheDocument();
      await skipUse(user);
      expect(await screen.findByRole("heading", { name: "Almost ready" })).toBeInTheDocument();
      expect(modelManagement.downloadModel).toHaveBeenCalledTimes(1);
      expect(screen.getByText("Parakeet is still downloading. You can try it the moment it’s done.")).toBeInTheDocument();
      expect(screen.getByText("281 of 670 MB")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try it" })).toBeDisabled();
      expect(screen.queryByRole("button", { name: /retry/i })).not.toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: "Try it for real" })).not.toBeInTheDocument();

      modelManagement.downloadProgress = {};
      modelManagement.verifyingModels = new Set(["base.en"]);
      rerender();
      expect(screen.getByText("Checking Parakeet. This happens once, and you can try it the moment it’s done.")).toBeInTheDocument();
      expect(screen.queryByText(/isn’t connected yet/)).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try it" })).toBeDisabled();
      modelManagement.verifyingModels = new Set<string>();

      Object.assign(modelManagement, { downloadErrors: { "base.en": "error sending request: connection reset" } });
      view.rerender(
        <OnboardingDesktop
          onComplete={onCompleteMock}
          licenseStatus={licensed}
          modelManagement={modelManagement as never}
        />,
      );
      expect(screen.getByRole("alert")).toHaveTextContent("The download stopped. The connection dropped. Check your internet and try again.");
      expect(screen.getByText("Parakeet has to finish downloading before you can try it.")).toBeInTheDocument();
      expect(screen.queryByText(/still downloading/)).not.toBeInTheDocument();
      expect(screen.queryByText("Parakeet · download stopped")).not.toBeInTheDocument();
      expect(screen.queryByText(/connection reset/)).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /retry/i }));
      expect(modelManagement.downloadModel).toHaveBeenCalledTimes(2);

      delete (modelManagement as { downloadErrors?: unknown }).downloadErrors;
      modelManagement.models["base.en"] = { ...modelManagement.models["base.en"], downloaded: true };
      rerender();
      expect(await screen.findByText("Parakeet is ready")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Try it" }));
      expect(await screen.findByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
      await pastTry(user);
      expect(await screen.findByRole("heading", { name: /welcome back/i })).toBeInTheDocument();
    },
  );

  it("keeps the step count when a trial starts mid-flow", async () => {
    const user = userEvent.setup();
    const view = renderOnboarding({ licenseStatus: { status: "none" } });
    await openSource(user);
    expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuemax", "13");
    view.rerender(
      <OnboardingDesktop
        onComplete={onCompleteMock}
        licenseStatus={{ status: "trial", trial_days_left: 7 }}
        modelManagement={modelManagement as never}
      />,
    );
    expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuemax", "13");
    expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "1");
  });

  const reachTry = async (user: User) => {
    await reachSetup(user);
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await skipUse(user);
    await screen.findByRole("heading", { name: "Try it for real" });
  };
  const emit = (event: string, payload: unknown) =>
    act(() => {
      for (const handler of eventListeners.get(event) ?? []) handler({ payload });
    });

  const tryCommands = (allowance: unknown = { kind: "tries", left: 10 }, heard = "um so Friday at three") => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_onboarding_try" ? Promise.resolve(allowance)
        : command === "start_onboarding_try" ? Promise.resolve({ id: "fffffffffffffffe", left: 9 })
        : command === "stop_onboarding_try" ? Promise.resolve({ heard })
        : base?.(command, ...rest),
    );
  };
  const neverRecords = () =>
    expect(invokeMock.mock.calls.some(([command]) => command === "start_recording" || command === "stop_recording")).toBe(false);

  it("shows the engine's own text on its own screen, then the fork", async () => {
    tryCommands();
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("arm_onboarding_try", { armed: true }));
    expect(screen.queryByRole("button", { name: /click here to talk|^stop$/i })).not.toBeInTheDocument();
    emit("onboarding-try-key", true);
    expect(await screen.findByText("Listening…")).toBeInTheDocument();
    emit("onboarding-try-key", true);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("stop_onboarding_try", { id: "fffffffffffffffe" }));
    expect(await screen.findByRole("heading", { name: "That’s you, word for word" })).toBeInTheDocument();
    expect(screen.getByText("You said")).toBeInTheDocument();
    expect(screen.getByText("um so Friday at three")).toBeInTheDocument();
    expect(screen.getByText("· 5 words")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /try again/i })).toBeInTheDocument();
    // Try hands the shortcut to Result without ever giving it back to the recorder.
    expect(invokeMock).not.toHaveBeenCalledWith("arm_onboarding_try", { armed: false });
    neverRecords();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByRole("heading", { name: "That’s the essentials" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^done for now/i }));
    expect(await screen.findByRole("heading", { name: "Keep talking like that, everywhere" })).toBeInTheDocument();
    expect(screen.getByText("You said it. Voicetypr typed it.")).toBeInTheDocument();
    expect(screen.getByText("um so Friday at three")).toBeInTheDocument();
    expect(screen.queryByText("Example of Polish")).not.toBeInTheDocument();
  });

  it("says the shortcut works when the shortcut itself started the try", async () => {
    tryCommands();
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", true);
    expect(await screen.findByText("You started this with your shortcut, so it works.")).toBeInTheDocument();
    expect(screen.queryByText(/clicked to talk/)).not.toBeInTheDocument();
    // The result screen keeps the shortcut, so pressing it here never records or starts a try.
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    const fromResult = invokeMock.mock.calls.length;
    emit("onboarding-try-key", true);
    expect(invokeMock.mock.calls.slice(fromResult).some(([command]) => command === "start_onboarding_try")).toBe(false);
    expect(invokeMock.mock.calls.slice(fromResult)).not.toContainEqual(["arm_onboarding_try", { armed: false }]);
    // Try again hands the shortcut back to Try without the recorder getting it in between.
    await user.click(screen.getByRole("button", { name: /try again/i }));
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    expect(invokeMock.mock.calls.slice(fromResult)).not.toContainEqual(["arm_onboarding_try", { armed: false }]);
    neverRecords();
  });

  it("after a try made by clicking on Windows, asks for one press and proves the shortcut with it", async () => {
    Object.assign(platformMock, { isMacOS: false, isWindows: true });
    tryCommands();
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    const talk = await screen.findByRole("button", { name: /click here to talk/i });
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("arm_onboarding_try", { armed: true }));
    await user.click(talk);
    await screen.findByText("Listening…");
    const fromStop = invokeMock.mock.calls.length;
    const since = () => invokeMock.mock.calls.slice(fromStop).map(([command, args]) => [command, args]);
    await user.click(screen.getByRole("button", { name: /click here to talk/i }));
    expect(await screen.findByText(/^You clicked to talk\. Press .+ once now to check it\.$/)).toBeInTheDocument();

    // The result screen takes the shortcut itself, so a press proves it instead of recording.
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    expect(since()).not.toContainEqual(["arm_onboarding_try", { armed: false }]);
    const fromPress = invokeMock.mock.calls.length;
    emit("onboarding-try-key", true);
    expect(await screen.findByText("Voicetypr heard that press. Your shortcut works.")).toBeInTheDocument();
    expect(screen.queryByText(/clicked to talk/)).not.toBeInTheDocument();
    // The step stays armed after the proof, so a second press is still not a recording.
    emit("onboarding-try-key", true);
    expect(invokeMock.mock.calls.slice(fromPress)).not.toContainEqual(["arm_onboarding_try", { armed: false }]);
    expect(invokeMock.mock.calls.slice(fromPress).some(([command]) => command === "start_onboarding_try")).toBe(false);
    neverRecords();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await waitFor(() => expect(invokeMock.mock.calls.slice(fromPress)).toContainEqual(["arm_onboarding_try", { armed: false }]));
  });

  it("shows the really cleaned text on the result and as Buy's proof when Polish cleaned the try", async () => {
    polishStatus = { ...BUILTIN_READY, builtin: "first_try" };
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_onboarding_try" ? Promise.resolve({ kind: "tries", left: 10 })
        : command === "start_onboarding_try" ? Promise.resolve({ id: "fffffffffffffffe", left: 9 })
        : command === "stop_onboarding_try"
          ? Promise.resolve({ heard: "um so thursday no friday at three", cleaned: "Friday at three." })
          : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", true);
    expect(await screen.findByRole("heading", { name: "That’s you, cleaned up" })).toBeInTheDocument();
    expect(screen.getByText("Voicetypr cleaned it")).toBeInTheDocument();
    expect(screen.getByText("Friday at three.")).toBeInTheDocument();
    // The pill counts the words that were typed: the cleaned text, not what was heard.
    expect(screen.getByText("· 3 words")).toBeInTheDocument();
    neverRecords();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await user.click(await screen.findByRole("button", { name: /^done for now/i }));
    expect(await screen.findByRole("heading", { name: "Keep talking like that, everywhere" })).toBeInTheDocument();
    expect(screen.getByText("Friday at three.")).toBeInTheDocument();
    expect(screen.queryByText("Example of Polish")).not.toBeInTheDocument();
  });

  it.each([
    ["Skip for now", { kind: "tries", left: 9 }],
    ["the used-up screen's Continue", { kind: "usedUp" }],
  ])("keeps the user's own words on Buy after a try, then %s and the deeper path", async (_, later) => {
    tryCommands();
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("arm_onboarding_try", { armed: true }));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", true);
    await screen.findByRole("heading", { name: "That’s you, word for word" });
    tryCommands(later);
    await user.click(screen.getByRole("button", { name: /try again/i }));
    await screen.findByRole("heading", { name: later.kind === "usedUp" ? "Your first tries are used up" : "Try it for real" });
    await user.click(screen.getByRole("button", { name: later.kind === "usedUp" ? /^continue$/i : /skip for now/i }));
    await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
    await screen.findByRole("heading", { name: "What will you mostly dictate?" });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await user.click(await screen.findByRole("button", { name: /skip for now/i }));
    expect(await screen.findByRole("heading", { name: "Keep talking like that, everywhere" })).toBeInTheDocument();
    expect(screen.getByText("You said it. Voicetypr typed it.")).toBeInTheDocument();
    expect(screen.getByText("um so Friday at three")).toBeInTheDocument();
    expect(screen.queryByText("Example of Polish")).not.toBeInTheDocument();
  });

  it("offers a click to talk on macOS when Accessibility was skipped", async () => {
    permissionState.accessibility = false;
    try {
      tryCommands();
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await reachTry(user);
      await user.click(await screen.findByRole("button", { name: "Or click here to talk" }));
      expect(await screen.findByText("Listening…")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Or click here to talk" }));
      expect(await screen.findByRole("heading", { name: "That’s you, word for word" })).toBeInTheDocument();
      expect(screen.getByText("um so Friday at three")).toBeInTheDocument();
      neverRecords();
    } finally {
      permissionState.accessibility = true;
    }
  });

  it("says Polish didn’t run on the try even when Polish is on", async () => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_ai_settings" ? Promise.resolve({ enabled: true })
        : command === "polish_can_run" ? Promise.resolve(true) : base?.(command, ...rest),
    );
    tryCommands(undefined, "um so let's move the sync to thursday no friday at three");
    const user = userEvent.setup();
    renderOnboarding();
    await reachTry(user);
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", true);
    expect(await screen.findByText("um so let's move the sync to thursday no friday at three")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "That’s you, word for word" })).toBeInTheDocument();
    expect(screen.getByText(/Polish didn’t run on this try, so there was no AI clean-up/)).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "That’s you, cleaned up" })).not.toBeInTheDocument();
  });

  it("starts and stops the try from the user's shortcut while the step is on screen", async () => {
    tryCommands();
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", false);
    expect(invokeMock).not.toHaveBeenCalledWith("stop_onboarding_try", expect.anything());
    emit("onboarding-try-key", true);
    expect(await screen.findByText("um so Friday at three")).toBeInTheDocument();
    expect(invokeMock.mock.calls.filter(([command]) => command === "start_onboarding_try")).toHaveLength(1);
    neverRecords();
  });

  it("shows nothing from a try that ended when the window lost focus", async () => {
    tryCommands();
    let answer: ((value: { heard: string }) => void) | undefined;
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "stop_onboarding_try" ? new Promise((resolve) => { answer = resolve; }) : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachTry(user);
    await waitFor(() => expect(eventListeners.get("onboarding-try-key")?.size).toBe(1));
    emit("onboarding-try-key", true);
    await screen.findByText("Listening…");
    emit("onboarding-try-key", true);
    await screen.findByText("Transcribing…");
    act(() => { window.dispatchEvent(new Event("blur")); });
    await act(async () => { answer?.({ heard: "said while away" }); });
    expect(screen.queryByText("said while away")).not.toBeInTheDocument();
    expect(screen.queryByText("Transcribing…")).not.toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
  });

  it("says this device's tries are used up and moves on to the fork", async () => {
    tryCommands({ kind: "usedUp" });
    const user = userEvent.setup();
    renderOnboarding({ licenseStatus: { status: "none" } });
    await reachSetup(user);
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await skipUse(user);
    expect(await screen.findByRole("heading", { name: "Your first tries are used up" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Try it for real" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(await screen.findByRole("heading", { name: "That’s the essentials" })).toBeInTheDocument();
    expect(invokeMock.mock.calls.some(([command]) => command === "start_onboarding_try")).toBe(false);
    neverRecords();
  });

  it("clears the network route when this Mac is chosen, even before the saved route has loaded", async () => {
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
      command === "get_active_remote_server" ? new Promise(() => undefined) : base?.(command, ...rest),
    );
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    expect(invokeMock).toHaveBeenCalledWith("set_active_remote_server", { serverId: null });
  });

  it("asks for the microphone on Permissions and holds Continue until it is allowed on macOS", async () => {
    permissionState.microphone = "not_determined";
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Allow microphone" }));
    expect(permissionState.requestMicrophone).toHaveBeenCalledTimes(1);
    expect(invokeMock).not.toHaveBeenCalledWith("start_onboarding_try");
  });

  it("explains a microphone switched off before the try and opens its settings", async () => {
    const user = userEvent.setup();
    const view = renderOnboarding();
    await reachTry(user);
    permissionState.microphone = "denied";
    view.rerender(
      <OnboardingDesktop onComplete={onCompleteMock} licenseStatus={licensed} modelManagement={modelManagement as never} />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(/The microphone is off for Voicetypr/);
    await user.click(screen.getByRole("button", { name: "Open System Settings" }));
    expect(invokeMock).toHaveBeenCalledWith("open_microphone_settings");
  });

  it("lets Accessibility be skipped once the microphone is allowed", async () => {
    permissionState.accessibility = false;
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    expect(screen.getByRole("button", { name: "Enable Accessibility" })).toBeInTheDocument();
    expect(screen.getByText("Allowed")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Skip Accessibility, I’ll paste myself" }));
    await screen.findByRole("heading", { name: "Your shortcut" });
    await skipUse(user);
    await pastTry(user);
    await screen.findByRole("heading", { name: /welcome back/i });
  });

  it("hides the Accessibility skip once Accessibility is allowed", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    expect(screen.getAllByText("Allowed")).toHaveLength(2);
    expect(screen.queryByRole("button", { name: /skip accessibility/i })).not.toBeInTheDocument();
  });

  it("saves the Windows shortcut once while registration is pending", async () => {
    Object.assign(platformMock, { isMacOS: false, isWindows: true });
    const user = userEvent.setup();
    renderOnboarding();
    await reachSetup(user);
    await toShortcut(user);
    let resolveSave: (() => void) | undefined;
    const pendingSave = new Promise<void>((resolve) => {
      resolveSave = resolve;
    });
    // The shown shortcut is the saved one, so the save is the mode write alone.
    const modeSaves = () => updateSettingsMock.mock.calls.filter(([values]) => "recording_mode" in (values as object));
    updateSettingsMock.mockImplementation((values: object) => ("recording_mode" in values ? pendingSave : Promise.resolve()));
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
    expect(modeSaves()).toHaveLength(1);
    await act(async () => {
      resolveSave?.();
      await pendingSave;
    });
    await screen.findByRole("heading", { name: "Let AI tidy your words" });
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: "Try it for real" });
    expect(modeSaves()).toHaveLength(1);
  });

  describe("buy and trial steps", () => {
    const fillContact = async (user: User) => {
      await user.type(await screen.findByLabelText("Name"), "Priya Raman");
      await user.type(screen.getByLabelText("Email"), "priya@example.com");
    };
    const BUY_HEADING = "Keep talking like that, everywhere";
    // The paid screens come last, after the first try and the fork.
    const reachPaid = async (user: User) => {
      await reachSetup(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await skipUse(user);
      await pastTry(user);
    };
    const reachBuy = async (user: User) => {
      await reachPaid(user);
      await screen.findByRole("heading", { name: BUY_HEADING });
    };
    const reachTrial = async (user: User) => {
      await reachBuy(user);
      await user.click(screen.getByRole("button", { name: "Start 7-day trial · No card" }));
      await screen.findByRole("heading", { name: "Start your 7-day trial" });
      await fillContact(user);
    };

    it("puts Buy after the first try, and asks for a name and email only after Start 7-day trial", async () => {
      const start = vi.fn().mockResolvedValue(null);
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, onStartTrial: start });
      await openSource(user);
      expect(screen.queryByRole("button", { name: /start 7-day trial/i })).not.toBeInTheDocument();
      await throughLanguage(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: /let voicetypr hear you/i });
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await skipUse(user);
      await pastTry(user);
      await screen.findByRole("heading", { name: BUY_HEADING });
      expect(screen.getByRole("progressbar", { name: "Setup progress" })).toHaveAttribute("aria-valuenow", "10");
      expect(screen.getByRole("button", { name: /^buy now/i })).toBeInTheDocument();
      expect(screen.getByText("Example of Polish")).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /decide later/i })).not.toBeInTheDocument();
      expect(screen.queryByText(/upgrade/i)).not.toBeInTheDocument();
      expect(screen.queryByLabelText("Email")).not.toBeInTheDocument();
      expect(screen.queryByRole("checkbox", { name: /share anonymous crash reports/i })).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Start 7-day trial · No card" }));
      await screen.findByRole("heading", { name: "Start your 7-day trial" });
      await fillContact(user);
      await user.click(screen.getByRole("button", { name: "Start trial" }));
      expect(start).toHaveBeenCalledWith("Priya Raman", "priya@example.com");
      expect(await screen.findByRole("heading", { name: "You’re set, Priya" })).toBeInTheDocument();
      expect(invokeMock.mock.calls.some(([command]) => command === "start_recording")).toBe(false);
    });

    it("says Voicetypr couldn’t be reached, never that the trial ended, when the start fails", async () => {
      const start = vi.fn().mockResolvedValue("trial_unreachable");
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: null, onStartTrial: start });
      await reachTrial(user);
      await user.click(screen.getByRole("button", { name: "Start trial" }));
      expect(await screen.findByRole("heading", { name: "Couldn’t reach Voicetypr" })).toBeInTheDocument();
      expect(screen.queryByText(/expired|trial ended|trial has ended/i)).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /i have a key/i })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /try again/i }));
      expect(start).toHaveBeenCalledTimes(2);
      expect(start).toHaveBeenLastCalledWith("Priya Raman", "priya@example.com");
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      expect(await screen.findByRole("heading", { name: "Start your 7-day trial" })).toBeInTheDocument();
      expect(screen.getByLabelText("Email")).toHaveValue("priya@example.com");
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      expect(await screen.findByRole("heading", { name: BUY_HEADING })).toBeInTheDocument();
    });

    it.each([
      ["trial_rate_limited", /Too many attempts, so your trial hasn’t started/],
      ["trial_email_used", /This email has already been used for a trial/],
    ] as const)("keeps the user on the name and email page on %s", async (error, message) => {
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, onStartTrial: vi.fn().mockResolvedValue(error) });
      await reachTrial(user);
      await user.click(screen.getByRole("button", { name: "Start trial" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(message);
      expect(screen.getByRole("heading", { name: "Start your 7-day trial" })).toBeInTheDocument();
      expect(screen.getByLabelText("Email")).toHaveValue("priya@example.com");
      expect(screen.queryByText(/trial ended|trial has ended/i)).not.toBeInTheDocument();
    });

    it("skips Buy when this device already has a license", async () => {
      const user = userEvent.setup();
      renderOnboarding({ onStartTrial: vi.fn() });
      await finishSetup(user);
      expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
      expect(screen.getByText(/Your licence is active\./)).toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: BUY_HEADING })).not.toBeInTheDocument();
    });

    it.each([
      ["a new device", { status: "none" }, BUY_HEADING],
      ["a device whose trial ended", { status: "expired" }, "Your free week is over"],
    ] as const)("opens pricing and then the key screen on Buy now on %s", async (_name, licenseStatus, heading) => {
      const openPricing = vi.fn().mockResolvedValue(undefined);
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus, onOpenPricing: openPricing });
      await reachPaid(user);
      await screen.findByRole("heading", { name: heading });
      await user.click(screen.getByRole("button", { name: /^buy now/i }));
      expect(openPricing).toHaveBeenCalledTimes(1);
      expect(await screen.findByRole("heading", { name: "Enter your licence key" })).toBeInTheDocument();
      expect(screen.getByRole("textbox", { name: "Licence key" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /buy on voicetypr\.com/i }));
      expect(openPricing).toHaveBeenCalledTimes(2);
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      expect(await screen.findByRole("heading", { name: heading })).toBeInTheDocument();
    });

    it("shows a key error in plain words, then goes straight to Done once a key activates", async () => {
      const activate = vi.fn()
        .mockResolvedValueOnce("That key didn’t work. Check it against your receipt email.")
        .mockResolvedValueOnce(null);
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, onActivateLicense: activate });
      await reachBuy(user);
      await user.click(screen.getByRole("button", { name: /i have a key/i }));
      expect(screen.getByRole("button", { name: "Activate" })).toBeDisabled();
      await user.type(screen.getByRole("textbox", { name: "Licence key" }), "VT-BAD");
      await user.click(screen.getByRole("button", { name: "Activate" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("That key didn’t work. Check it against your receipt email.");
      expect(screen.getByRole("heading", { name: "Enter your licence key" })).toBeInTheDocument();
      await user.clear(screen.getByRole("textbox", { name: "Licence key" }));
      await user.type(screen.getByRole("textbox", { name: "Licence key" }), "VT-GOOD");
      await user.click(screen.getByRole("button", { name: "Activate" }));
      expect(activate).toHaveBeenLastCalledWith("VT-GOOD");
      expect(await screen.findByRole("heading", { name: "Voicetypr is yours" })).toBeInTheDocument();
    });

    it("signs Buy from Moinul without a reply-time promise", async () => {
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, onStartTrial: vi.fn() });
      await reachBuy(user);
      expect(screen.getByText("Made by Moinul. I read every email.")).toBeInTheDocument();
      expect(screen.queryByText(/within|Made by Moin\b/)).not.toBeInTheDocument();
    });

    it("offers only Buy now and a key when this device's trial has ended", async () => {
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "expired" }, onStartTrial: vi.fn() });
      await reachPaid(user);
      expect(await screen.findByRole("heading", { name: "Your free week is over" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /start 7-day trial/i })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /^buy now/i })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /i have a key/i })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^back$/i })).not.toBeInTheDocument();
      expect(screen.queryByText(/upgrade|trial ended/i)).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /i have a key/i }));
      expect(await screen.findByRole("textbox", { name: "Licence key" })).toBeInTheDocument();
    });

    it("rechecks the licence on reaching Buy, so a status that changed since launch is shown", async () => {
      const recheck = vi.fn().mockResolvedValue(undefined);
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, onRecheckLicense: recheck, onStartTrial: vi.fn() });
      await reachPaid(user);
      await waitFor(() => expect(recheck).toHaveBeenCalledTimes(1));
    });

    it("runs one check for one Recheck, without an automatic second check when it clears the failure", async () => {
      const recheck = vi.fn().mockResolvedValue(undefined);
      const user = userEvent.setup();
      const props = { licenseStatus: { status: "none" as const }, onRecheckLicense: recheck, onStartTrial: vi.fn() };
      const view = renderOnboarding({ ...props, licenseCheckFailed: true });
      await reachPaid(user);
      await user.click(await screen.findByRole("button", { name: /recheck/i }));
      view.rerender(
        <OnboardingDesktop onCompletionStart={onCompletionStartMock} onCompletionError={onCompletionErrorMock} onComplete={onCompleteMock} modelManagement={modelManagement as never} {...props} licenseCheckFailed={false} />,
      );
      await screen.findByRole("heading", { name: BUY_HEADING });
      expect(recheck).toHaveBeenCalledTimes(1);
    });

    it("offers a recheck instead of Buy when the licence check failed, without saying the trial ended", async () => {
      const recheck = vi.fn().mockResolvedValue(undefined);
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" }, licenseCheckFailed: true, onRecheckLicense: recheck });
      await reachPaid(user);
      expect(await screen.findByRole("heading", { name: "Couldn’t check your licence" })).toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: BUY_HEADING })).not.toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: "Your free week is over" })).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^back$/i })).not.toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /recheck/i }));
      expect(recheck).toHaveBeenCalledTimes(1);
      // Never held: the app opens, where dictation without a trial is refused with its reason.
      await user.click(screen.getByRole("button", { name: "Finish later" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("home"));
      expect(localStorage.getItem("setup_resume_step")).toBe("buy");
    });

    it("reopens at Buy after the window closed there, and forgets it once onboarding completes", async () => {
      const user = userEvent.setup();
      const first = renderOnboarding({ licenseStatus: { status: "none" }, onStartTrial: vi.fn().mockResolvedValue(null) });
      await reachBuy(user);
      expect(localStorage.getItem("setup_resume_step")).toBe("buy");
      first.unmount();

      renderOnboarding({ licenseStatus: { status: "none" }, onStartTrial: vi.fn().mockResolvedValue(null) });
      expect(await screen.findByRole("heading", { name: BUY_HEADING })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "Start 7-day trial · No card" }));
      await fillContact(user);
      await user.click(screen.getByRole("button", { name: "Start trial" }));
      await user.click(await screen.findByRole("button", { name: "Start using Voicetypr" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledTimes(1));
      expect(localStorage.getItem("setup_resume_step")).toBeNull();
    });
  });

  describe("the tour", () => {
    const reachTour = async (user: User) => {
      await reachSetup(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await skipUse(user);
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      await screen.findByRole("heading", { name: "What will you mostly dictate?" });
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: "Fix a word once" });
    };

    it("opens the capabilities page from Done's See what Voicetypr can do", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachTour(user);
      await user.click(screen.getByRole("button", { name: /skip for now/i }));
      await screen.findByRole("heading", { name: "Welcome back" });
      await user.click(screen.getByRole("button", { name: "See what Voicetypr can do" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("capabilities"));
    });

    it("opens the section the tour remembered once setup is done", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachTour(user);
      await user.click(screen.getByRole("button", { name: "Open Dictionary" }));
      expect(screen.getByRole("button", { name: "Opens after setup" })).toHaveAttribute("aria-pressed", "true");
      await user.click(screen.getByRole("button", { name: /^next$/i }));
      expect(await screen.findByRole("heading", { name: "Say “new line”" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      expect(await screen.findByRole("button", { name: "Opens after setup" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /skip for now/i }));
      await screen.findByRole("heading", { name: "Welcome back" });
      await user.click(screen.getByRole("button", { name: "Start using Voicetypr" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("dictionary"));
    });

    it("goes to Buy after the tour on a device without a licence", async () => {
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await reachTour(user);
      await user.click(screen.getByRole("button", { name: /skip for now/i }));
      expect(await screen.findByRole("heading", { name: "Keep talking like that, everywhere" })).toBeInTheDocument();
    });
  });

  describe("the Polish switch", () => {
    it("shows Polish on by default, says nothing is kept, and turns it off for the next dictation", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      const toggle = screen.getByRole("switch", { name: "Clean up what I say" });
      expect(toggle).toBeChecked();
      expect(screen.getByRole("status")).toHaveTextContent("Your words go to Voicetypr’s server to be cleaned, then straight back. Nothing is kept.");
      expect(screen.queryByRole("heading", { name: "What will you mostly dictate?" })).not.toBeInTheDocument();
      await user.click(toggle);
      // The same saved setting Settings → Polish writes, which the next dictation reads.
      expect(updateSettingsMock).toHaveBeenCalledWith({ builtin_polish_enabled: false }, { publishAfterSave: true });
      expect(await screen.findByRole("status")).toHaveTextContent("No AI cleanup. Your Dictionary and voice commands still apply.");
    });

    it("keeps Polish off for an existing install that never chose it", async () => {
      delete (settingsState as Record<string, unknown>).builtin_polish_enabled;
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      expect(screen.getByRole("switch", { name: "Clean up what I say" })).not.toBeChecked();
      expect(updateSettingsMock).not.toHaveBeenCalledWith({ builtin_polish_enabled: true }, { publishAfterSave: true });
    });

    it("drops the promise and the switch while Voicetypr's server isn't cleaning up dictation", async () => {
      polishStatus = { ...BUILTIN_READY, builtin: "unreachable" };
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await reachPolish(user);
      expect(await screen.findByRole("status")).toHaveTextContent(
        "Voicetypr’s server isn’t cleaning up dictation right now, so your first try shows your words as heard.",
      );
      expect(screen.queryByText(/to be cleaned, then straight back/)).not.toBeInTheDocument();
      expect(screen.queryByRole("switch", { name: "Clean up what I say" })).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Continue" })).toBeEnabled();
    });

    it.each([
      ["not_entitled", "Not available on this device: built-in Polish needs a trial started with your email, or a license."],
    ])("shows the saved choice, says why it can't run and lets it be turned off when the server says %s", async (builtin, line) => {
      polishStatus = { ...BUILTIN_READY, builtin };
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      expect(await screen.findByText(line)).toBeInTheDocument();
      const toggle = screen.getByRole("switch", { name: "Clean up what I say" });
      expect(toggle).toBeChecked();
      expect(toggle).toBeEnabled();
      await user.click(toggle);
      expect(updateSettingsMock).toHaveBeenCalledWith({ builtin_polish_enabled: false }, { publishAfterSave: true });
    });

    it("shows the saved choice while Voicetypr's server is still being asked, never an off it can't change", async () => {
      const base = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
        command === "polish_status" ? new Promise(() => undefined) : base?.(command, ...rest),
      );
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await reachPolish(user);
      const toggle = screen.getByRole("switch", { name: "Clean up what I say" });
      expect(toggle).toBeChecked();
      expect(toggle).toBeEnabled();
    });

    it("offers the switch before any trial, on the First try's own allowance", async () => {
      polishStatus = { ...BUILTIN_READY, builtin: "first_try" };
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await reachPolish(user);
      const toggle = screen.getByRole("switch", { name: "Clean up what I say" });
      expect(toggle).toBeChecked();
      expect(toggle).toBeEnabled();
    });

    it("says where Polish can be turned off and keeps the screen for a user's own provider", async () => {
      polishStatus = { will_run: true, own_provider_ready: true, own_provider_enabled: true, builtin_enabled: false, builtin: "own_provider" };
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      expect(screen.getByRole("status")).toHaveTextContent("Polish is on and set up with your own AI provider.");
      expect(screen.queryByRole("switch")).not.toBeInTheDocument();
    });

    it("opens Settings → Polish after setup for a user who wants their own provider", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: "Use my own AI provider" }));
      expect(screen.getByRole("button", { name: "Settings → Polish opens after setup" })).toHaveAttribute("aria-pressed", "true");
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^done for now/i }));
      await user.click(await screen.findByRole("button", { name: "Start using Voicetypr" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("polish"));
    });

    it("says so on the step when the switch couldn't be saved, and offers to skip it", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      updateSettingsMock.mockImplementationOnce(() => Promise.reject(new Error("disk")));
      await user.click(screen.getByRole("switch", { name: "Clean up what I say" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Voicetypr couldn’t save the Polish switch.");
      await user.click(screen.getByRole("button", { name: "Skip this step" }));
      expect(await screen.findByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
    });
  });

  describe("what you mostly dictate", () => {
    const reachUse = async (user: User) => {
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      await screen.findByRole("heading", { name: "What will you mostly dictate?" });
    };
    const reachTourStart = () => screen.findByRole("heading", { name: "Fix a word once" });

    it("comes first on the deeper path only when Polish is on", async () => {
      Object.assign(settingsState, { builtin_polish_enabled: false });
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      await reachTourStart();
      expect(screen.queryByRole("heading", { name: "What will you mostly dictate?" })).not.toBeInTheDocument();
    });

    it("skips the style pick on the deeper path while Voicetypr's server isn't cleaning up dictation", async () => {
      polishStatus = { ...BUILTIN_READY, builtin: "unreachable" };
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      await reachTourStart();
      expect(screen.queryByRole("heading", { name: "What will you mostly dictate?" })).not.toBeInTheDocument();
    });

    it("applies the pick at once when built-in Polish is on, then starts the tour", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachUse(user);
      await user.click(screen.getByRole("button", { name: "Messages and email" }));
      expect(screen.getByRole("button", { name: "Messages and email" })).toHaveAttribute("aria-pressed", "true");
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await reachTourStart();
      expect(invokeMock).toHaveBeenCalledWith("update_enhancement_options", { options: { preset: "Message" } });
      // Kept too, so a provider of the user's own starts in the same style.
      expect(updateSettingsMock).toHaveBeenCalledWith({ starting_polish_style: "Message" });
    });

    it("waits to apply the pick when the user's own provider is set up but off", async () => {
      polishStatus = { will_run: false, own_provider_ready: true, own_provider_enabled: false, builtin_enabled: false, builtin: "own_provider" };
      Object.assign(settingsState, { builtin_polish_enabled: false });
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await user.click(await screen.findByRole("button", { name: /skip for now/i }));
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      // Own provider off: Polish isn't on, so the deeper path starts with the tour.
      await reachTourStart();
    });

    it("sets the style right away when the user's own provider is on", async () => {
      polishStatus = { will_run: true, own_provider_ready: true, own_provider_enabled: true, builtin_enabled: false, builtin: "own_provider" };
      const user = userEvent.setup();
      renderOnboarding();
      await reachUse(user);
      await user.click(screen.getByRole("button", { name: "Code and tech notes" }));
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await reachTourStart();
      expect(invokeMock).toHaveBeenCalledWith("update_enhancement_options", { options: { preset: "Code" } });
      expect(updateSettingsMock).not.toHaveBeenCalledWith({ starting_polish_style: "Code" });
    });

    it("continues without a pick, keeping today's default style", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachUse(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await reachTourStart();
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ starting_polish_style: expect.anything() }));
      expect(updateSettingsMock).not.toHaveBeenCalledWith({ starting_polish_style: null });
      expect(invokeMock).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
    });

    it("goes back from the tour to the pick, and from the pick to the fork", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachUse(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await reachTourStart();
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      await screen.findByRole("heading", { name: "What will you mostly dictate?" });
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      await screen.findByRole("heading", { name: "That’s the essentials" });
    });
  });

  describe("every step can be skipped or left for later", () => {
    const skipForNow = async (user: User) => user.click(screen.getByRole("button", { name: /^skip for now/i }));
    const PERMISSIONS = "Let Voicetypr hear you and type for you";

    it("Skip on Where keeps dictation where it runs and drops a pick never continued", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      await user.click(screen.getByRole("radio", { name: /cloud, with your key/i }));
      await skipForNow(user);
      await screen.findByRole("heading", { name: "Which language do you speak?" });
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      expect(await screen.findByRole("heading", { name: "Choose a model for this Mac" })).toBeInTheDocument();
    });

    it("Skip on the language keeps the language on screen", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: "Which language do you speak?" });
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: ENGINE_HEADING })).toBeInTheDocument();
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ speech_language: expect.anything() }));
    });

    it("Skip on a cloud provider with no key writes nothing and says no model is in force", async () => {
      settingsState.current_model = "";
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      await pickSource(user, /cloud, with your key/i);
      expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
      const before = invokeMock.mock.calls.length;
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: PERMISSIONS })).toBeInTheDocument();
      expect(screen.getByText("No model yet. Home shows it until you choose one.")).toBeInTheDocument();
      expect(invokeMock.mock.calls.slice(before).map(([command]) => command)).not.toContain("set_active_remote_server");
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: expect.anything() }));
    });

    it("Skip on Engine keeps another computer in force over a cloud engine, never falling to the cloud", async () => {
      settingsState.current_model = "soniox";
      settingsState.current_model_engine = "soniox";
      const base = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
        command === "get_active_remote_server" ? Promise.resolve("remote-1") : base?.(command, ...rest),
      );
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      await waitFor(() => expect(screen.getByRole("radio", { name: /^another computer/i })).toHaveAttribute("aria-checked", "true"));
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: "Which language do you speak?" });
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await screen.findByRole("heading", { name: "Use another computer on your network" });
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: PERMISSIONS })).toBeInTheDocument();
      expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: expect.anything() }));
    });

    it("a denied microphone says why beside its recovery, Skip moves on, and the next screen says it is still off", async () => {
      permissionState.microphone = "denied";
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      expect(screen.getByRole("button", { name: /^continue$/i })).toBeDisabled();
      expect(await screen.findByText(/The microphone is off for Voicetypr\. Switch it on in System Settings\./)).toBeInTheDocument();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(screen.getByRole("button", { name: "Open System Settings" })).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: /^skip for now/i }));
      expect(await screen.findByRole("heading", { name: "Your shortcut" })).toBeInTheDocument();
      expect(screen.getByText(/microphone is still off for Voicetypr/)).toBeInTheDocument();
    });

    it("Skip on the shortcut saves the default and names it on the next screen", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: "Let AI tidy your words" })).toBeInTheDocument();
      expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "toggle"));
      // What the writer saved is adopted, so a later settings save can't restore the old shortcut.
      expect(adoptSavedMock).toHaveBeenCalledWith({ hotkey: "Alt+Space", recording_mode: "toggle" });
      expect(screen.getByText(/^Your shortcut is .*Space\. Change it any time in Settings → Shortcuts\.$/)).toBeInTheDocument();
    });

    it("Skip on the shortcut keeps Hold to talk for a hold-to-talk user", async () => {
      Object.assign(settingsState, { recording_mode: "push_to_talk" });
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      expect(screen.getByRole("radio", { name: /^hold to talk/i })).toHaveAttribute("aria-checked", "true");
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: "Let AI tidy your words" })).toBeInTheDocument();
      expect(invokeMock).toHaveBeenCalledWith(...primaryWrite("combo", "Alt+Space", "hold"));
      expect(adoptSavedMock).toHaveBeenCalledWith({ hotkey: "Alt+Space", recording_mode: "push_to_talk" });
      await user.click(screen.getByRole("button", { name: /^back$/i }));
      expect(await screen.findByRole("radio", { name: /^hold to talk/i })).toHaveAttribute("aria-checked", "true");
    });

    it("Skip on the shortcut still moves on when no shortcut can be saved, and says so", async () => {
      const base = invokeMock.getMockImplementation();
      invokeMock.mockImplementation((command: string, args?: unknown) =>
        command === "set_primary_recording_shortcut" ? Promise.reject("Failed to register") : base?.(command, args));
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: "Let AI tidy your words" })).toBeInTheDocument();
      expect(screen.getByText("Voicetypr couldn’t save or check a shortcut. Set one in Settings → Shortcuts.")).toBeInTheDocument();
    });

    it("Skip on Polish keeps the switch as it is", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await skipForNow(user);
      expect(await screen.findByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ builtin_polish_enabled: expect.anything() }), expect.anything());
    });

    it("Skip on the style keeps today's style and goes on to the tour", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachPolish(user);
      await user.click(screen.getByRole("button", { name: /^continue$/i }));
      await skipForNow(user);
      await user.click(await screen.findByRole("button", { name: /^set your style and see what else it does/i }));
      await screen.findByRole("heading", { name: "What will you mostly dictate?" });
      await skipForNow(user);
      expect(await screen.findByRole("button", { name: /^next$/i })).toBeInTheDocument();
      expect(invokeMock).not.toHaveBeenCalledWith("update_enhancement_options", expect.anything());
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ starting_polish_style: expect.anything() }));
    });

    it("Finish later opens the app on Home and remembers the step", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await reachSetup(user);
      await toShortcut(user);
      await user.click(screen.getByRole("button", { name: "Finish later" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("home"));
      expect(updateSettingsMock).toHaveBeenCalledWith({ onboarding_completed: true }, { publishAfterSave: true });
      expect(localStorage.getItem("setup_resume_step")).toBe("shortcut");
    });

    it("Finish later applies nothing Continue hasn't: the engine stays as it was", async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      await user.click(screen.getByRole("radio", { name: /cloud, with your key/i }));
      await user.click(screen.getByRole("button", { name: "Finish later" }));
      await waitFor(() => expect(onCompleteMock).toHaveBeenCalledWith("home"));
      expect(invokeMock).not.toHaveBeenCalledWith("set_active_remote_server", expect.anything());
      expect(updateSettingsMock).not.toHaveBeenCalledWith(expect.objectContaining({ current_model: expect.anything() }));
      expect(localStorage.getItem("setup_left_for_later")).toBe("1");
    });

    it("reopens on the step that asks for what this session knew", async () => {
      localStorage.setItem("setup_resume_step", "try");
      renderOnboarding();
      expect(await screen.findByRole("heading", { name: "Try it for real" })).toBeInTheDocument();
    });

    it("offers Skip on Where only once the place in force has been read", async () => {
      const base = invokeMock.getMockImplementation();
      let answer: (id: string | null) => void = () => {};
      invokeMock.mockImplementation((command: string, ...rest: unknown[]) =>
        command === "get_active_remote_server" ? new Promise((resolve) => { answer = resolve; }) : base?.(command, ...rest),
      );
      const user = userEvent.setup();
      renderOnboarding();
      await openSource(user);
      expect(screen.queryByRole("button", { name: /skip/i })).toBeNull();
      await act(async () => answer("remote-1"));
      expect(await screen.findByRole("button", { name: /skip/i })).toBeInTheDocument();
    });

    it("opens the app for this session when leaving for later can't be saved", async () => {
      const onOpenAnyway = vi.fn();
      const user = userEvent.setup();
      renderOnboarding({ onOpenAnyway });
      await openSource(user);
      updateSettingsMock.mockImplementationOnce(() => Promise.reject(new Error("disk")));
      await user.click(screen.getByRole("button", { name: "Finish later" }));
      await waitFor(() => expect(onOpenAnyway).toHaveBeenCalledTimes(1));
      expect(onCompleteMock).not.toHaveBeenCalled();
      expect(onCompletionErrorMock).toHaveBeenCalledTimes(1);
    });

    it("offers Finish later but no skip on Buy, where the choice is the user's own", async () => {
      const user = userEvent.setup();
      renderOnboarding({ licenseStatus: { status: "none" } });
      await finishSetup(user);
      expect(await screen.findByRole("heading", { name: "Keep talking like that, everywhere" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Finish later" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^skip for now/i })).not.toBeInTheDocument();
    });
  });
});
