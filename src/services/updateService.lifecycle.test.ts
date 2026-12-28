import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { message } from "@tauri-apps/plugin-dialog";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  message: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-notification", () => ({
  sendNotification: vi.fn(),
  isPermissionGranted: vi.fn(),
  requestPermission: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("sonner", () => ({
  toast: {
    info: vi.fn(),
    success: vi.fn(),
    error: vi.fn(),
    dismiss: vi.fn(),
  },
}));

import { UpdateService, type AppUpdateInfo } from "@/services/updateService";
import type { AppSettings } from "@/types";

const direct = {
  channel: "direct",
  is_store_install: false,
  package_family_name: null,
} as const;

const testSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  hotkey: "CommandOrControl+Shift+Space",
  current_model: "base.en",
  speech_language: "en",
  theme: "system",
  ...overrides,
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve;
    reject = promiseReject;
  });
  return { promise, resolve, reject };
}

describe("UpdateService lifecycle races", () => {
  let service: UpdateService;

  beforeEach(() => {
    window.localStorage.clear();
    vi.clearAllMocks();
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    service = UpdateService.getInstance();
  });

  it("does not start the startup check when disposed while distribution detection is pending", async () => {
    const distribution = deferred<typeof direct>();
    const setIntervalSpy = vi.spyOn(window, "setInterval");
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "get_distribution_info") return distribution.promise;
      return Promise.resolve(undefined);
    });

    const initializing = service.initialize(testSettings());
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("get_distribution_info"));
    service.dispose();
    distribution.resolve(direct);
    await initializing;

    expect(invoke).not.toHaveBeenCalledWith("check_for_app_update");
    expect(setIntervalSpy).not.toHaveBeenCalled();
    setIntervalSpy.mockRestore();
  });

  it("does not arm daily checks when disposed while the startup check is in flight", async () => {
    const updateCheck = deferred<AppUpdateInfo | null>();
    const setIntervalSpy = vi.spyOn(window, "setInterval");
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "get_distribution_info") return Promise.resolve(direct);
      if (command === "check_for_app_update") return updateCheck.promise;
      return Promise.resolve(undefined);
    });

    const initializing = service.initialize(testSettings());
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("check_for_app_update"));
    service.dispose();
    updateCheck.resolve(null);
    await initializing;

    expect(setIntervalSpy).not.toHaveBeenCalled();
    setIntervalSpy.mockRestore();
  });

  describe("deferred restart", () => {
    const beta = { version: "2.1.0-beta.6", body: "Notes", channel: "beta" } as AppUpdateInfo;
    let stateReads: Array<ReturnType<typeof deferred<{ state: string }>>>;

    const restartCalls = () =>
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "restart_after_update");

    beforeEach(() => {
      stateReads = [];
      vi.mocked(message).mockResolvedValue("Install and restart");
      vi.mocked(invoke).mockImplementation((command) => {
        if (command === "get_distribution_info") return Promise.resolve(direct);
        if (command === "check_for_app_update") return Promise.resolve(beta);
        if (command === "get_current_recording_state") {
          const read = deferred<{ state: string }>();
          stateReads.push(read);
          return read.promise;
        }
        return Promise.resolve(undefined);
      });
    });

    it("re-checks instead of stranding the restart when the session ends during the state read", async () => {
      await service.checkNow();
      service.setSessionActive(true);
      const installing = service.promptInstall();
      await vi.waitFor(() => expect(stateReads).toHaveLength(1));

      service.setSessionActive(false);
      stateReads[0].resolve({ state: "recording" });

      await vi.waitFor(() => expect(stateReads).toHaveLength(2));
      stateReads[1].resolve({ state: "idle" });
      await installing;

      expect(restartCalls()).toHaveLength(1);
    });

    it("defers when a session starts during the state read, then restarts when it ends", async () => {
      await service.checkNow();
      const installing = service.promptInstall();
      await vi.waitFor(() => expect(stateReads).toHaveLength(1));

      service.setSessionActive(true);
      stateReads[0].resolve({ state: "idle" });
      await installing;

      expect(restartCalls()).toHaveLength(0);

      service.setSessionActive(false);
      await vi.waitFor(() => expect(stateReads).toHaveLength(2));
      stateReads[1].resolve({ state: "idle" });
      await vi.waitFor(() => expect(restartCalls()).toHaveLength(1));
    });

    it("does not read the state again when an idle session is reported idle again", async () => {
      await service.checkNow();
      const installing = service.promptInstall();
      await vi.waitFor(() => expect(stateReads).toHaveLength(1));

      service.setSessionActive(false);
      stateReads[0].resolve({ state: "idle" });
      await installing;

      expect(stateReads).toHaveLength(1);
      expect(restartCalls()).toHaveLength(1);
    });
  });
});
