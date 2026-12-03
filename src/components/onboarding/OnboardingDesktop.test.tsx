import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { OnboardingDesktop } from "./OnboardingDesktop";
import { HOTKEY_CHECK_QUIET_MS } from "./useOnboardingDesktop";

const {
  invokeMock,
  updateSettingsMock,
  onCompleteMock,
  onCompletionStartMock,
  onCompletionErrorMock,
  eventListeners,
  modelManagement,
  settingsState,
} = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  updateSettingsMock: vi.fn(),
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
    } as Record<string, any>,
    modelOrder: ["base.en"],
    downloadProgress: {},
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
    settings: settingsState,
    updateSettings: updateSettingsMock,
  }),
}));

vi.mock("@/hooks/useMicrophonePermission", () => ({
  useMicrophonePermission: () => ({
    hasPermission: true,
    checkPermission: vi.fn().mockResolvedValue(true),
    requestPermission: vi.fn().mockResolvedValue(true),
  }),
}));

vi.mock("@/hooks/useAccessibilityPermission", () => ({
  useAccessibilityPermission: () => ({
    hasPermission: true,
    checkPermission: vi.fn().mockResolvedValue(true),
    requestPermission: vi.fn().mockResolvedValue(true),
  }),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@/components/sections/ReportProblemSection", () => ({
  ReportProblemSection: () => <p>Report a problem form</p>,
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

const onOpenAnywayMock = vi.fn();

const platformMock = vi.hoisted(() => ({ isMacOS: true, isWindows: false, isLinux: false }));
vi.mock("@/lib/platform", () => platformMock);

const licenseState = vi.hoisted(() => ({
  status: { status: "trial", trial_days_left: 7 } as { status: string; trial_days_left?: number },
  openPurchasePage: vi.fn(),
  checkStatus: vi.fn(),
}));
vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => ({
    status: licenseState.status,
    isLoading: false,
    openPurchasePage: licenseState.openPurchasePage,
    checkStatus: licenseState.checkStatus,
  }),
}));
const onShowLicenseMock = vi.fn();

const renderOnboarding = () =>
  render(
    <OnboardingDesktop
      onCompletionStart={onCompletionStartMock}
      onCompletionError={onCompletionErrorMock}
      onComplete={onCompleteMock}
      onOpenAnyway={onOpenAnywayMock}
      onShowLicense={onShowLicenseMock}
      modelManagement={modelManagement as never}
    />,
  );

beforeEach(() => {
  vi.clearAllMocks();
  Object.assign(platformMock, { isMacOS: true, isWindows: false, isLinux: false });
  licenseState.status = { status: "trial", trial_days_left: 7 };
  eventListeners.clear();
  Object.assign(settingsState, {
    hotkey: "CommandOrControl+Shift+Space",
    current_model: "base.en",
    current_model_engine: "whisper",
    speech_language: "en",
    onboarding_completed: false,
  });
  delete (settingsState as Record<string, unknown>).transcription_acceleration;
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
  updateSettingsMock.mockImplementation((updates: Partial<typeof settingsState>) => {
    Object.assign(settingsState, updates);
    return Promise.resolve();
  });
  invokeMock.mockImplementation((command: string) => {
    switch (command) {
      case "discover_remote_servers":
        return Promise.resolve([]);
      case "list_remote_servers":
        return Promise.resolve([]);
      case "get_active_remote_server":
        return Promise.resolve(null);
      case "set_active_remote_server":
      case "set_global_shortcut":
        return Promise.resolve(true);
      case "get_telemetry_status":
      case "get_product_analytics_status":
        return Promise.resolve({ enabled: true });
      default:
        return Promise.resolve(null);
    }
  });
});

/** Saves the hotkey step, then presses the shortcut through the check and continues. */
async function saveHotkeyAndHearIt(
  user: ReturnType<typeof userEvent.setup>,
  bindingId = "primary",
) {
  await user.click(screen.getByRole("button", { name: /save hotkey/i }));
  await screen.findByText("Press it now to check");
  await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("arm_hotkey_check", { armed: true }));
  act(() => {
    for (const handler of eventListeners.get("hotkey-check-heard") ?? [])
      handler({ payload: bindingId });
  });
  await screen.findByText("Voicetypr heard it");
  await user.click(screen.getByRole("button", { name: /^continue$/i }));
}

describe("OnboardingDesktop", () => {
  it("saves the hotkey and reaches success without a sample transcription", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: /you're all set/i });
    expect(screen.queryByText(/do your first transcription/i)).not.toBeInTheDocument();
    expect(eventListeners.has("transcription-added")).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "CommandOrControl+Shift+Space",
    });

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    expect(updateSettingsMock).toHaveBeenCalledWith(
      { onboarding_completed: true },
      { publishAfterSave: true },
    );
    expect(onCompleteMock).toHaveBeenCalledTimes(1);
    expect(onCompleteMock).toHaveBeenCalledWith();
  });

  it("explains a refused hotkey and offers the default hotkey or a report", async () => {
    const user = userEvent.setup();
    settingsState.hotkey = "Backquote";
    invokeMock.mockImplementation((command: string, args?: { shortcut?: string }) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "set_global_shortcut":
          return args?.shortcut === "Backquote"
            ? Promise.reject(
                "Invalid key combination: Single-key shortcuts must be a function key (F1-F24), a numpad key, or a navigation key",
              )
            : Promise.resolve(true);
        default:
          return Promise.resolve(null);
      }
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    expect(
      await screen.findByText("Voicetypr can't use that key as a hotkey."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/failed to continue onboarding/i)).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /report a problem/i }));
    expect(await screen.findByText("Report a problem form")).toBeInTheDocument();
    await user.keyboard("{Escape}");

    await user.click(screen.getByRole("button", { name: /continue with/i }));

    await screen.findByRole("heading", { name: /you're all set/i });
    expect(invokeMock).toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "CommandOrControl+Shift+Space",
    });
    expect(updateSettingsMock).toHaveBeenCalledWith(
      expect.objectContaining({ hotkey: "CommandOrControl+Shift+Space", recording_mode: "toggle" }),
    );
    expect(screen.getByText(/anywhere to start recording/i)).toBeInTheDocument();
  });

  it("moves on and says so when even the default hotkey cannot be saved", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "set_global_shortcut":
          return Promise.reject("Failed to save settings: disk full");
        default:
          return Promise.resolve(null);
      }
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    expect(await screen.findByText("Voicetypr couldn't save your settings.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /continue with/i }));

    await screen.findByRole("heading", { name: /you're all set/i });
    expect(screen.getByText(/couldn't confirm your hotkey/i)).toBeInTheDocument();
  });

  it("names the problem when leaving the readiness step fails", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "set_active_remote_server":
          return Promise.reject("Failed to save remote settings");
        default:
          return Promise.resolve(null);
      }
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    expect(
      await screen.findByText("Voicetypr couldn't save where dictation runs."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/failed to continue onboarding/i)).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /report a problem/i }));
    expect(await screen.findByText("Report a problem form")).toBeInTheDocument();
  });

  it("does not offer to open Voicetypr while the privacy choices are unsaved", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await screen.findByRole("heading", { name: /you're all set/i });

    invokeMock.mockImplementation((command: string) =>
      command === "set_telemetry_consent"
        ? Promise.reject("consent store unavailable")
        : Promise.resolve(null),
    );
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    expect(
      await screen.findByText("Voicetypr couldn't save your privacy choices."),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /open voicetypr anyway/i }),
    ).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /report a problem/i })).toBeInTheDocument();
  });

  it("lets the user open Voicetypr when finishing setup cannot be saved", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await screen.findByRole("heading", { name: /you're all set/i });

    updateSettingsMock.mockRejectedValueOnce("Failed to save settings: disk full");
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    expect(
      await screen.findByText("Voicetypr couldn't save that setup is finished."),
    ).toBeInTheDocument();
    expect(onCompleteMock).not.toHaveBeenCalled();
    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await user.click(screen.getByRole("button", { name: /open voicetypr anyway/i }));
    await waitFor(() => expect(onOpenAnywayMock).toHaveBeenCalledTimes(1));
    expect(invokeMock).toHaveBeenLastCalledWith("set_product_analytics_consent", {
      enabled: false,
    });
  });

  it("disables a stale onboarding hold binding when a combo hotkey is saved", async () => {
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
    const userModifier = {
      ...onboardingHold,
      id: "user-extra-modifier",
      modifier: { modifier: "control", side: "left" },
    };
    invokeMock.mockImplementation((command: string) => {
      switch (command) {
        case "discover_remote_servers":
        case "list_remote_servers":
          return Promise.resolve([]);
        case "get_active_remote_server":
          return Promise.resolve(null);
        case "set_active_remote_server":
        case "set_global_shortcut":
          return Promise.resolve(true);
        case "get_shortcut_settings":
          return Promise.resolve({ bindings: [userBinding, onboardingHold, userModifier] });
        default:
          return Promise.resolve(null);
      }
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: /you're all set/i });

    // Combo save registers the primary global shortcut AND disables only the
    // onboarding-created hold binding, so recording can never fire from both a
    // global shortcut and a modifier_hold trigger at once. The disabled row
    // stays, and the user's own lone-modifier shortcut stays enabled.
    expect(invokeMock).toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "CommandOrControl+Shift+Space",
    });
    expect(invokeMock).toHaveBeenCalledWith("update_shortcut_settings", {
      settings: { bindings: [userBinding, { ...onboardingHold, enabled: false }, userModifier] },
    });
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
        case "get_shortcut_settings":
          return Promise.resolve({ bindings: [existingHold] });
        case "set_active_remote_server":
        case "set_global_shortcut":
        case "update_shortcut_settings":
          return Promise.resolve(true);
        default:
          return Promise.resolve(null);
      }
    });

    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user, "onboarding-primary-hold");

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("update_shortcut_settings", {
        settings: { bindings: [existingHold] },
      });
    });
    expect(invokeMock).not.toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "Alt+Space",
    });
  });

  it("keeps the selected local model when onboarding is rerun", async () => {
    const user = userEvent.setup();

    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    expect(
      await screen.findByRole("heading", { name: /choose a local model/i }),
    ).toBeInTheDocument();
    expect(screen.getByText("Active")).toBeInTheDocument();
    expect(settingsState.current_model).toBe("base.en");
    expect(updateSettingsMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ current_model: expect.any(String) }),
    );
  });

  it("shows local, cloud, and remote as explicit source choices", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));

    expect(
      screen.getByRole("heading", { name: /choose where transcription runs/i }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /use a local model/i })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: /use a cloud provider/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /use another voicetypr/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /continue/i })).toBeEnabled();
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
      if (command === "get_active_remote_server") return activeRemote;
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      return Promise.resolve(null);
    });

    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /use a cloud provider/i }));

    await act(async () => {
      resolveActiveRemote("remote-1");
      await activeRemote;
    });

    expect(screen.getByRole("button", { name: /use a cloud provider/i })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: /use another voicetypr/i })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
  });

  it("does not overwrite a selected model when remote restore resolves late", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    let resolveActiveRemote!: (serverId: string | null) => void;
    const activeRemote = new Promise<string | null>((resolve) => {
      resolveActiveRemote = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_active_remote_server") return activeRemote;
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      return Promise.resolve(null);
    });

    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(await screen.findByText("Base English"));

    await act(async () => {
      resolveActiveRemote("remote-1");
      await activeRemote;
    });

    expect(screen.getByRole("heading", { name: /choose a local model/i })).toBeInTheDocument();
    expect(updateSettingsMock).toHaveBeenCalledWith({
      current_model: "base.en",
      current_model_engine: "whisper",
    });
  });

  it("guides users to select a downloaded local model before continuing", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    expect(screen.getByText(/^Select a downloaded model$/)).toBeInTheDocument();
    expect(screen.getByText(/onboarding needs one selected/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /continue/i })).toBeDisabled();
  });

  it("lets remote-first users switch to local setup from the empty remote state", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /use another Voicetypr/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    await user.click(await screen.findByRole("button", { name: /choose local instead/i }));

    expect(screen.getByRole("heading", { name: /choose a local model/i })).toBeInTheDocument();
    expect(screen.getByText(/^Select a downloaded model$/)).toBeInTheDocument();
  });

  it("allows an online remote Voicetypr source without a local model", async () => {
    const user = userEvent.setup();
    settingsState.current_model = "";
    modelManagement.models = {} as Record<string, any>;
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
        case "set_global_shortcut":
          return Promise.resolve(true);
        default:
          return Promise.resolve(null);
      }
    });

    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /use another Voicetypr/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    const useServerButton = await screen.findByRole("button", {
      name: /use this server/i,
    });
    await user.click(useServerButton);

    expect(invokeMock).toHaveBeenCalledWith("set_active_remote_server", {
      serverId: "remote-1",
    });
    expect(screen.getByRole("button", { name: /continue/i })).toBeEnabled();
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
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /use a cloud provider/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    expect(screen.getByRole("heading", { name: /connect a cloud provider/i })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /add api key/i }));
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
    expect(screen.getByRole("button", { name: /continue/i })).toBeEnabled();
  });

  it("Windows GPU toggle ON→OFF persists 'cpu' (default state: acceleration undefined → switch ON)", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    // settingsState.transcription_acceleration is undefined → switch resolves to ON
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    const gpuSwitch = screen.getByRole("switch", { name: /use gpu acceleration/i });
    expect(gpuSwitch).toBeInTheDocument();
    expect(gpuSwitch).toHaveAttribute("aria-checked", "true");

    await user.click(gpuSwitch);
    expect(updateSettingsMock).toHaveBeenCalledWith({ transcription_acceleration: "cpu" });
  });

  it("Windows GPU toggle OFF→ON persists 'auto' (prior state: acceleration 'cpu' → switch OFF)", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    (settingsState as Record<string, unknown>).transcription_acceleration = "cpu";
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    const gpuSwitch = screen.getByRole("switch", { name: /use gpu acceleration/i });
    expect(gpuSwitch).toHaveAttribute("aria-checked", "false");

    await user.click(gpuSwitch);
    expect(updateSettingsMock).toHaveBeenCalledWith({ transcription_acceleration: "auto" });
  });

  it("does not show the GPU toggle on macOS", async () => {
    // platformMock defaults to isMacOS:true, isWindows:false (reset by beforeEach)
    const user = userEvent.setup();
    renderOnboarding();

    // Navigate through macOS flow to readiness (welcome→source→permissions→readiness)
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i })); // source→permissions
    await user.click(screen.getByRole("button", { name: /continue/i })); // permissions→readiness

    expect(screen.queryByText(/use gpu acceleration/i)).not.toBeInTheDocument();
  });

  it("cannot save or advance while the field is refusing a lone Ctrl on Windows", async () => {
    platformMock.isMacOS = false;
    platformMock.isWindows = true;
    const user = userEvent.setup();
    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    await user.click(screen.getByTitle("Change hotkey"));
    fireEvent.keyDown(window, { key: "Control", code: "ControlLeft", ctrlKey: true });
    fireEvent.keyUp(window, { key: "Control", code: "ControlLeft" });

    expect(
      await screen.findByText(/on its own doesn't work as a hotkey on Windows/),
    ).toBeInTheDocument();
    const saves = screen.getAllByRole("button", { name: /^save hotkey$/i });
    for (const save of saves) {
      expect(save).toBeDisabled();
      await user.click(save);
    }
    expect(invokeMock).not.toHaveBeenCalledWith("set_global_shortcut", expect.anything());
    expect(screen.queryByText("Press it now to check")).not.toBeInTheDocument();
  });

  it("ignores a different recording shortcut and keeps waiting for the saved one", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    await screen.findByText("Press it now to check");
    act(() => {
      for (const handler of eventListeners.get("hotkey-check-heard") ?? [])
        handler({ payload: "my-extra-shortcut" });
    });
    expect(screen.getByText("Press it now to check")).toBeInTheDocument();
    expect(screen.queryByText("Voicetypr heard it")).not.toBeInTheDocument();
  });

  it("says when the check cannot run and keeps the saved shortcut", async () => {
    const user = userEvent.setup();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: { armed?: boolean }) =>
      command === "arm_hotkey_check" && args?.armed
        ? Promise.reject("not available")
        : base?.(command, args),
    );
    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    await screen.findByText("Voicetypr couldn't check the shortcut. Continue keeps it.");
    expect(screen.queryByText("Press it now to check")).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));
    await screen.findByRole("heading", { name: /you're all set/i });
    expect(invokeMock).toHaveBeenCalledWith("arm_hotkey_check", { armed: false });
  });

  it(
    "says when it hasn't heard the shortcut and still hears a later press",
    { timeout: 20_000 },
    async () => {
      const user = userEvent.setup();
      renderOnboarding();
      await user.click(screen.getByRole("button", { name: /start setup/i }));
      await user.click(screen.getByRole("button", { name: /continue/i }));
      await user.click(screen.getByRole("button", { name: /continue/i }));
      await user.click(screen.getByRole("button", { name: /continue/i }));
      await user.click(screen.getByRole("button", { name: /save hotkey/i }));
      await screen.findByText("Press it now to check");

      expect(
        await screen.findByText(
          "Voicetypr hasn't heard it yet. Press it again, or pick another shortcut with the pencil.",
          undefined,
          { timeout: HOTKEY_CHECK_QUIET_MS + 2_000 },
        ),
      ).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /^continue$/i })).toBeEnabled();

      act(() => {
        for (const handler of eventListeners.get("hotkey-check-heard") ?? [])
          handler({ payload: "primary" });
      });
      expect(screen.getByText("Voicetypr heard it")).toBeInTheDocument();
      expect(screen.queryByText(/hasn't heard it yet/)).not.toBeInTheDocument();
    },
  );

  it("holds the recording shortcut while the field captures keys without counting it as the check", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    await user.click(screen.getByTitle("Change hotkey"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("arm_hotkey_check", { armed: true }),
    );
    act(() => {
      for (const handler of eventListeners.get("hotkey-check-heard") ?? [])
        handler({ payload: "primary" });
    });
    expect(screen.queryByText("Voicetypr heard it")).not.toBeInTheDocument();

    await user.click(screen.getByTitle("Cancel"));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenLastCalledWith("arm_hotkey_check", { armed: false }),
    );
  });

  it("keeps a shortcut nobody pressed and disarms the check", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    await user.click(screen.getByTitle("Change hotkey"));
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());
    await user.click(screen.getByTitle("Save hotkey"));
    await user.click(screen.getByRole("button", { name: /save hotkey/i }));

    await screen.findByText("Press it now to check");
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("arm_hotkey_check", { armed: true }),
    );
    expect(invokeMock.mock.calls.map(([command]) => command)).not.toContain("start_recording");

    expect(screen.queryByRole("button", { name: /continue with/i })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /^continue$/i }));

    await screen.findByRole("heading", { name: /you're all set/i });
    expect(invokeMock).not.toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "CommandOrControl+Shift+Space",
    });
    expect(updateSettingsMock).not.toHaveBeenCalledWith(
      expect.objectContaining({ hotkey: "CommandOrControl+Shift+Space" }),
    );
    expect(invokeMock).toHaveBeenCalledWith("arm_hotkey_check", { armed: false });
  });

  it("saves isolated_tap binding when bare modifier captured with Hold to talk OFF", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    // Navigate to hotkey step (macOS: welcome→source→permissions→readiness→hotkey)
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    // Enter HotkeyInput edit mode
    await user.click(screen.getByTitle("Change hotkey"));

    // Simulate Right Alt bare modifier press + release; waitFor ensures the
    // keydown listener is attached and pendingBareModifier is set before clicking Save.
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());

    // Save within HotkeyInput (the checkmark icon button)
    await user.click(screen.getByTitle("Save hotkey"));

    // Hold to talk is OFF by default; save the step
    await saveHotkeyAndHearIt(user, "onboarding-primary-hold");

    await screen.findByRole("heading", { name: /you're all set/i });

    // isolated_tap / toggle_recording / pressed
    expect(invokeMock).toHaveBeenCalledWith("update_shortcut_settings", {
      settings: {
        bindings: [
          expect.objectContaining({
            id: "onboarding-primary-hold",
            trigger_kind: "isolated_tap",
            action: "toggle_recording",
            trigger: "pressed",
            modifier: { modifier: "alt", side: "right" },
            shortcut: "",
          }),
        ],
      },
    });
    expect(updateSettingsMock).toHaveBeenCalledWith(
      expect.objectContaining({ recording_mode: "toggle" }),
    );
  });

  it("saves modifier_hold binding when bare modifier captured with Hold to talk ON", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    // Navigate to hotkey step
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));

    // Enter HotkeyInput edit mode
    await user.click(screen.getByTitle("Change hotkey"));

    // Simulate Right Alt bare modifier press + release
    fireEvent.keyDown(window, { key: "Alt", code: "AltRight", altKey: true });
    fireEvent.keyUp(window, { key: "Alt", code: "AltRight" });
    await waitFor(() => expect(screen.getByTitle("Save hotkey")).not.toBeDisabled());

    // Save within HotkeyInput
    await user.click(screen.getByTitle("Save hotkey"));

    // Toggle "Hold to talk" ON
    await user.click(screen.getByRole("switch", { name: /hold to talk/i }));

    // Save the step
    await saveHotkeyAndHearIt(user, "onboarding-primary-hold");

    await screen.findByRole("heading", { name: /you're all set/i });

    // modifier_hold / hold_to_record / hold
    expect(invokeMock).toHaveBeenCalledWith("update_shortcut_settings", {
      settings: {
        bindings: [
          expect.objectContaining({
            id: "onboarding-primary-hold",
            trigger_kind: "modifier_hold",
            action: "hold_to_record",
            trigger: "hold",
            modifier: { modifier: "alt", side: "right" },
            shortcut: "",
          }),
        ],
      },
    });
    expect(updateSettingsMock).toHaveBeenCalledWith(
      expect.objectContaining({ recording_mode: "push_to_talk" }),
    );
  });

  it("defaults both privacy choices on and persists them on completion", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    // Navigate to the success step (welcome→source→permissions→readiness→hotkey).
    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: /you're all set/i });

    expect(screen.getByRole("checkbox", { name: /crash & error reporting/i })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: /usage analytics/i })).toBeChecked();

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: true });
      expect(invokeMock).toHaveBeenCalledWith("set_product_analytics_consent", {
        enabled: true,
      });
      expect(invokeMock).toHaveBeenCalledWith("record_onboarding_completed");
    });
  });

  it("tells a device whose trial has ended at the last step, with Buy now and I have a key", async () => {
    licenseState.status = { status: "expired", trial_days_left: 0 };
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: "Setup is done" });
    expect(licenseState.checkStatus).toHaveBeenCalled();
    expect(screen.queryByRole("heading", { name: /you're all set/i })).toBeNull();
    expect(screen.getByText("Your free trial has ended")).toBeInTheDocument();
    expect(screen.queryByText(/ready to use/i)).toBeNull();
    expect(screen.queryByText(/anywhere to start recording/i)).toBeNull();
    expect(screen.queryByText(/tip: turn on polish/i)).toBeNull();
    expect(screen.queryByText(/upgrade/i)).toBeNull();
    expect(screen.queryByRole("button", { name: /start using voicetypr/i })).toBeNull();
    expect(screen.getByRole("button", { name: "Open Voicetypr" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Buy now" }));
    expect(licenseState.openPurchasePage).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "I have a key" }));
    expect(onShowLicenseMock).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("record_onboarding_completed");
    });
  });

  it("stays in setup without opening License when I have a key cannot finish setup", async () => {
    licenseState.status = { status: "expired", trial_days_left: 0 };
    updateSettingsMock.mockImplementation(async (patch: Record<string, unknown>) => {
      if (patch.onboarding_completed) throw new Error("save failed");
    });
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await screen.findByRole("heading", { name: "Setup is done" });

    await user.click(screen.getByRole("button", { name: "I have a key" }));
    await screen.findByText(/couldn't save that setup is finished/i);
    expect(onShowLicenseMock).not.toHaveBeenCalled();
  });

  it("keeps the last step free of licence notices during an active trial", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: /you're all set/i });
    expect(screen.getByText(/ready to use/i)).toBeInTheDocument();
    expect(screen.getByText(/tip: turn on polish/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Buy now" })).not.toBeInTheDocument();
  });

  it("persists an analytics opt-out independently during onboarding", async () => {
    const user = userEvent.setup();
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);

    await screen.findByRole("heading", { name: /you're all set/i });

    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: true });
      expect(invokeMock).toHaveBeenCalledWith("set_product_analytics_consent", {
        enabled: false,
      });
    });
  });

  it("keeps onboarding active until both opt-outs are persisted", async () => {
    const user = userEvent.setup();
    let resolveAnalytics: (() => void) | undefined;
    const analyticsPersisted = new Promise<void>((resolve) => {
      resolveAnalytics = resolve;
    });
    invokeMock.mockImplementation((command: string) => {
      if (command === "set_product_analytics_consent") {
        return analyticsPersisted;
      }
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      if (command === "get_active_remote_server") {
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await user.click(screen.getByRole("checkbox", { name: /crash & error reporting/i }));
    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false });
      expect(invokeMock).toHaveBeenCalledWith("set_product_analytics_consent", {
        enabled: false,
      });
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

  it("keeps onboarding recoverable when analytics consent fails after diagnostics saves", async () => {
    const user = userEvent.setup();
    invokeMock.mockImplementation((command: string) => {
      if (command === "set_product_analytics_consent") {
        return Promise.reject(new Error("analytics consent store unavailable"));
      }
      if (command === "discover_remote_servers" || command === "list_remote_servers") {
        return Promise.resolve([]);
      }
      if (command === "get_active_remote_server") {
        return Promise.resolve(null);
      }
      return Promise.resolve(null);
    });
    renderOnboarding();

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await user.click(screen.getByRole("checkbox", { name: /crash & error reporting/i }));
    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(onCompletionErrorMock).toHaveBeenCalledTimes(1);
    });
    expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false });
    expect(invokeMock).not.toHaveBeenCalledWith("record_onboarding_completed");
    expect(
      updateSettingsMock.mock.calls.some(([updates]) => updates?.onboarding_completed === true),
    ).toBe(false);
    expect(onCompleteMock).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { name: /you're all set/i })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeEnabled();

    invokeMock.mockResolvedValue(null);
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(
        invokeMock.mock.calls.filter(([command]) => command === "set_product_analytics_consent"),
      ).toHaveLength(2);
      expect(updateSettingsMock).toHaveBeenCalledWith(
        { onboarding_completed: true },
        { publishAfterSave: true },
      );
      expect(onCompleteMock).toHaveBeenCalledTimes(1);
    });
    expect(onCompletionStartMock).toHaveBeenCalledTimes(2);
    expect(onCompletionErrorMock).toHaveBeenCalledTimes(1);
  });

  it("keeps opt-outs selected when the completion save fails and succeeds on retry", async () => {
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

    await user.click(screen.getByRole("button", { name: /start setup/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await user.click(screen.getByRole("button", { name: /continue/i }));
    await saveHotkeyAndHearIt(user);
    await user.click(screen.getByRole("checkbox", { name: /crash & error reporting/i }));
    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => expect(onCompletionErrorMock).toHaveBeenCalledTimes(1));
    expect(settingsState.onboarding_completed).toBe(false);
    expect(onCompleteMock).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { name: /you're all set/i })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: /crash & error reporting/i })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: /usage analytics/i })).not.toBeChecked();
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeEnabled();

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() => {
      expect(settingsState.onboarding_completed).toBe(true);
      expect(onCompleteMock).toHaveBeenCalledTimes(1);
    });
    expect(completionAttempts).toBe(2);
    expect(onCompletionStartMock).toHaveBeenCalledTimes(2);
    expect(onCompletionErrorMock).toHaveBeenCalledTimes(1);
  });
});

describe("setup footer links", () => {
  const stepsInOrder = [
    "welcome",
    "source",
    "permissions",
    "readiness",
    "hotkey",
    "success",
  ] as const;

  /** Walks from the welcome screen to the given step. */
  async function goTo(
    user: ReturnType<typeof userEvent.setup>,
    step: (typeof stepsInOrder)[number],
  ) {
    const depth = stepsInOrder.indexOf(step);
    if (depth >= 1) await user.click(screen.getByRole("button", { name: /start setup/i }));
    for (let i = 2; i <= Math.min(depth, 4); i++) {
      await user.click(screen.getByRole("button", { name: /continue/i }));
    }
    if (depth === 5) {
      await saveHotkeyAndHearIt(user);
      await screen.findByRole("heading", { name: /you're all set/i });
    }
  }

  function expectBothLinksOnce() {
    expect(screen.getAllByRole("button", { name: /^finish later$/i })).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: /^report a problem$/i })).toHaveLength(1);
    for (const alert of screen.queryAllByRole("alert")) {
      expect(within(alert).queryByRole("button", { name: /report a problem/i })).toBeNull();
    }
  }

  it.each(stepsInOrder.filter((step) => step !== "success"))(
    "shows Finish later and Report a problem on the %s step",
    async (step) => {
      const user = userEvent.setup();
      renderOnboarding();
      await goTo(user, step);
      expectBothLinksOnce();

      await user.click(screen.getByRole("button", { name: /^report a problem$/i }));
      expect(await screen.findByText("Report a problem form")).toBeInTheDocument();
    },
  );

  it("leaves the last step one way out, with Report a problem still in the footer", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await goTo(user, "success");

    expect(screen.queryByRole("button", { name: /^finish later$/i })).not.toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: /^report a problem$/i })).toHaveLength(1);
    expect(screen.getByRole("button", { name: /start using voicetypr/i })).toBeInTheDocument();
  });

  it.each(stepsInOrder.filter((step) => step !== "success"))(
    "Finish later on the %s step opens the app without saving privacy choices",
    async (step) => {
      const user = userEvent.setup();
      renderOnboarding();
      await goTo(user, step);

      await user.click(screen.getByRole("button", { name: /^finish later$/i }));

      await waitFor(() => expect(onOpenAnywayMock).toHaveBeenCalledTimes(1));
      const commands = invokeMock.mock.calls.map(([command]) => command);
      expect(commands).not.toContain("set_telemetry_consent");
      expect(commands).not.toContain("set_product_analytics_consent");
      expect(
        updateSettingsMock.mock.calls.some(([patch]) => patch?.onboarding_completed === true),
      ).toBe(false);
    },
  );

  it("finishing setup keeps stored privacy choices it has not read yet", async () => {
    const user = userEvent.setup();
    const base = invokeMock.getMockImplementation();
    invokeMock.mockImplementation((command: string, args?: unknown) =>
      command === "get_telemetry_status" || command === "get_product_analytics_status"
        ? new Promise(() => undefined)
        : base?.(command, args),
    );
    renderOnboarding();
    await goTo(user, "success");

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));

    await waitFor(() =>
      expect(updateSettingsMock).toHaveBeenCalledWith(
        expect.objectContaining({ onboarding_completed: true }),
        expect.anything(),
      ),
    );
    const commands = invokeMock.mock.calls.map(([command]) => command);
    expect(commands).not.toContain("set_telemetry_consent");
    expect(commands).not.toContain("set_product_analytics_consent");
  });

  it("never writes a privacy box whose stored value loads while finishing", async () => {
    const user = userEvent.setup();
    const base = invokeMock.getMockImplementation();
    let loadStored: (() => void) | undefined;
    const stored = new Promise<void>((resolve) => {
      loadStored = resolve;
    });
    let finishTelemetryWrite: (() => void) | undefined;
    invokeMock.mockImplementation((command: string, args?: unknown) => {
      if (command === "get_telemetry_status") return stored.then(() => ({ enabled: true }));
      if (command === "get_product_analytics_status")
        return stored.then(() => ({ enabled: false }));
      if (command === "set_telemetry_consent")
        return new Promise<void>((resolve) => {
          finishTelemetryWrite = resolve;
        });
      return base?.(command, args);
    });
    renderOnboarding();
    await goTo(user, "success");

    await user.click(screen.getByRole("checkbox", { name: /crash & error reporting/i }));
    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() => expect(finishTelemetryWrite).toBeDefined());
    await act(async () => {
      loadStored?.();
      await stored;
    });
    await act(async () => {
      finishTelemetryWrite?.();
    });

    await waitFor(() =>
      expect(updateSettingsMock).toHaveBeenCalledWith(
        expect.objectContaining({ onboarding_completed: true }),
        expect.anything(),
      ),
    );
    expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: false });
    expect(invokeMock.mock.calls.map(([command]) => command)).not.toContain(
      "set_product_analytics_consent",
    );
  });

  it("keeps a privacy choice made before the stored ones finish loading", async () => {
    const user = userEvent.setup();
    const base = invokeMock.getMockImplementation();
    let loadStored: (() => void) | undefined;
    const stored = new Promise<void>((resolve) => {
      loadStored = resolve;
    });
    invokeMock.mockImplementation((command: string, args?: unknown) =>
      command === "get_telemetry_status" || command === "get_product_analytics_status"
        ? stored.then(() => ({ enabled: true }))
        : base?.(command, args),
    );
    renderOnboarding();
    await goTo(user, "success");

    await user.click(screen.getByRole("checkbox", { name: /usage analytics/i }));
    await act(async () => {
      loadStored?.();
      await stored;
    });
    expect(screen.getByRole("checkbox", { name: /usage analytics/i })).not.toBeChecked();

    await user.click(screen.getByRole("button", { name: /start using voicetypr/i }));
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("set_product_analytics_consent", { enabled: false }),
    );
    expect(invokeMock).toHaveBeenCalledWith("set_telemetry_consent", { enabled: true });
  });

  it("Finish later saves the default hotkey first when none is saved", async () => {
    const user = userEvent.setup();
    settingsState.hotkey = "";
    renderOnboarding();
    await goTo(user, "source");

    await user.click(screen.getByRole("button", { name: /^finish later$/i }));

    await waitFor(() => expect(onOpenAnywayMock).toHaveBeenCalledTimes(1));
    expect(invokeMock).toHaveBeenCalledWith("set_global_shortcut", {
      shortcut: "CommandOrControl+Shift+Space",
    });
  });

  it("hides Report a problem while the hotkey field captures keys", async () => {
    const user = userEvent.setup();
    renderOnboarding();
    await goTo(user, "hotkey");

    await user.click(screen.getByTitle("Change hotkey"));

    expect(screen.queryByRole("button", { name: /^report a problem$/i })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^finish later$/i })).toBeInTheDocument();
  });
});
