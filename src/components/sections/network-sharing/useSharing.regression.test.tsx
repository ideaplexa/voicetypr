import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppSettings } from "@/types";
import type { SharingStatus } from "./types";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  updateSettings: vi.fn(async () => {}),
  settings: {
    current: null as AppSettings | null,
  },
  sharingStatus: {
    current: null as SharingStatus | null,
  },
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mocks.settings.current,
    updateSettings: mocks.updateSettings,
  }),
}));

vi.mock("sonner", () => ({
  toast: {
    success: mocks.toastSuccess,
    error: mocks.toastError,
  },
}));

import { useSharingControls } from "./useSharingControls";
import { useSharingStatus } from "./useSharingStatus";

function settings(overrides: Partial<AppSettings> = {}): AppSettings {
  return {
    current_model: "base.en",
    current_model_engine: "whisper",
    sharing_port: 47842,
    ...overrides,
  } as AppSettings;
}

function sharingStatus(overrides: Partial<SharingStatus> = {}): SharingStatus {
  return {
    enabled: false,
    port: null,
    model_name: null,
    server_name: null,
    active_connections: 0,
    password_configured: false,
    can_pair: false,
    binding_results: [],
    allow_model_control: false,
    allow_remote_paste: false,
    host_license_refusal: null,
    ...overrides,
  };
}

function useSharingHarness() {
  const sharing = useSharingStatus();
  const controls = useSharingControls({
    status: sharing.status,
    setStatus: sharing.setStatus,
    port: sharing.port,
    setPort: sharing.setPort,
    password: sharing.password,
    setPassword: sharing.setPassword,
    setShowPassword: sharing.setShowPassword,
    savedPort: sharing.savedPort,
    setSavedPort: sharing.setSavedPort,
    savedPassword: sharing.savedPassword,
    setSavedPassword: sharing.setSavedPassword,
    setLoading: sharing.setLoading,
    setSavingPort: sharing.setSavingPort,
    setSavingPassword: sharing.setSavingPassword,
    setSavingModelControl: sharing.setSavingModelControl,
    setSavingRemotePaste: sharing.setSavingRemotePaste,
    fetchStatus: sharing.fetchStatus,
    fetchFirewallStatus: sharing.fetchFirewallStatus,
    updateSettings: sharing.updateSettings,
  });
  return { ...sharing, ...controls };
}

function startSharingCalls() {
  return mocks.invoke.mock.calls.filter(([command]) => command === "start_sharing");
}

describe("network sharing settings regressions", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.settings.current = settings();
    mocks.sharingStatus.current = sharingStatus();
    mocks.updateSettings.mockResolvedValue(undefined);
    mocks.invoke.mockImplementation(async (command: string, payload?: unknown) => {
      switch (command) {
        case "get_sharing_status":
          return mocks.sharingStatus.current;
        case "stop_sharing":
          if (mocks.sharingStatus.current) {
            mocks.sharingStatus.current = { ...mocks.sharingStatus.current, enabled: false };
          }
          return undefined;
        case "start_sharing":
          if (mocks.sharingStatus.current) {
            const args = payload as { port?: number } | undefined;
            mocks.sharingStatus.current = {
              ...mocks.sharingStatus.current,
              enabled: true,
              port: args?.port ?? mocks.sharingStatus.current.port,
            };
          }
          return undefined;
        case "get_local_ips":
          return [];
        case "get_active_remote_server":
          return null;
        case "get_firewall_status":
          return { firewall_enabled: false, app_allowed: true, may_be_blocked: false };
        case "get_model_status":
          return {
            models: [
              {
                name: "base.en",
                display_name: "Base English",
                downloaded: true,
                engine: "whisper",
                kind: "local",
              },
              {
                name: "small.en",
                display_name: "Small English",
                downloaded: true,
                engine: "whisper",
                kind: "local",
              },
              {
                name: "soniox",
                display_name: "Soniox",
                downloaded: true,
                engine: "soniox",
                kind: "cloud",
              },
            ],
          };
        default:
          return undefined;
      }
    });
  });

  it("uses a persisted custom port that was already loaded when the card mounts", async () => {
    mocks.settings.current = settings({ sharing_port: 8080 });
    const { result } = renderHook(() => useSharingHarness());

    expect(result.current.port).toBe("8080");
    expect(result.current.savedPort).toBe("8080");

    await act(async () => {
      await result.current.handleToggleSharing(true);
    });

    expect(startSharingCalls()[0]?.[1]).toMatchObject({ port: 8080 });
  });

  it("does not carry an abandoned password draft into a later re-enable", async () => {
    mocks.sharingStatus.current = sharingStatus({
      enabled: true,
      port: 47842,
      model_name: "base.en",
    });
    const { result } = renderHook(() => useSharingHarness());
    await waitFor(() => expect(result.current.status.enabled).toBe(true));

    act(() => result.current.setPassword("draft-password"));
    await act(async () => {
      await result.current.handleToggleSharing(false);
    });
    expect(result.current.password).toBe("");
    expect(result.current.showPassword).toBe(false);

    await act(async () => {
      await result.current.handleToggleSharing(true);
    });

    expect(startSharingCalls()[0]?.[1]).toMatchObject({
      password: null,
      preservePassword: true,
    });
  });

  it("restarts after a model switch on the saved port rather than an unsaved draft", async () => {
    mocks.sharingStatus.current = sharingStatus({
      enabled: true,
      port: 47842,
      model_name: "base.en",
    });
    const { result, rerender } = renderHook(() => useSharingHarness());
    await waitFor(() => expect(result.current.status.enabled).toBe(true));

    act(() => result.current.setPort("5555"));
    mocks.settings.current = settings({ current_model: "small.en" });
    rerender();

    await waitFor(() => expect(startSharingCalls()).toHaveLength(1));
    expect(startSharingCalls()[0]?.[1]).toMatchObject({ port: 47842 });
  });

  it("does not restart sharing when the new selection is a cloud model", async () => {
    mocks.sharingStatus.current = sharingStatus({
      enabled: true,
      port: 47842,
      model_name: "base.en",
    });
    const { result, rerender } = renderHook(() => useSharingHarness());
    await waitFor(() => expect(result.current.status.enabled).toBe(true));

    mocks.settings.current = settings({
      current_model: "soniox",
      current_model_engine: "soniox",
    });
    rerender();
    await act(async () => {
      await Promise.resolve();
    });

    expect(startSharingCalls()).toHaveLength(0);
  });

  it.each(["handleSavePort", "handleSavePassword"] as const)(
    "%s restarts sharing once when triggered twice at once",
    async (save) => {
      mocks.sharingStatus.current = sharingStatus({
        enabled: true,
        port: 47842,
        model_name: "base.en",
      });
      const { result } = renderHook(() => useSharingHarness());
      await waitFor(() => expect(result.current.status.enabled).toBe(true));
      act(() => {
        result.current.setPort("5555");
        result.current.setPassword("secret");
      });

      await act(async () => {
        await Promise.all([result.current[save](), result.current[save]()]);
      });

      expect(mocks.invoke.mock.calls.filter(([command]) => command === "stop_sharing")).toHaveLength(1);
      expect(startSharingCalls()).toHaveLength(1);
    },
  );

  it("persists remote paste opt-in and disables it when the password is removed", async () => {
    mocks.sharingStatus.current = sharingStatus({
      enabled: true,
      port: 47842,
      model_name: "base.en",
      password_configured: true,
    });
    const { result } = renderHook(() => useSharingHarness());
    await waitFor(() => expect(result.current.status.enabled).toBe(true));

    await act(async () => {
      await result.current.handleToggleRemotePaste(true);
    });
    expect(mocks.invoke).toHaveBeenCalledWith("update_remote_paste_enabled", { enabled: true });
    expect(result.current.status.allow_remote_paste).toBe(true);

    mocks.sharingStatus.current = sharingStatus({
      enabled: true,
      port: 47842,
      model_name: "base.en",
      password_configured: true,
    });
    act(() => result.current.setPassword(""));
    await act(async () => {
      await result.current.handleSavePassword();
    });
    expect(mocks.invoke).toHaveBeenCalledWith("update_remote_paste_enabled", { enabled: false });
    expect(result.current.status.allow_remote_paste).toBe(false);
  });
});
