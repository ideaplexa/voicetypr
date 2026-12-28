import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { message } from "@tauri-apps/plugin-dialog";
import { toast } from "sonner";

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

const beta: AppUpdateInfo = { version: "2.1.0-beta.6", body: "Notes", channel: "beta" };
const storage = new Map<string, string>();
const restartAfterUpdate = vi.fn<() => Promise<void>>();

const testSettings = (overrides: Partial<AppSettings> = {}): AppSettings => ({
  hotkey: "CmdOrCtrl+Shift+Space",
  current_model: "tiny.en",
  speech_language: "en",
  theme: "system",
  ...overrides,
});

Object.defineProperty(window, "localStorage", {
  configurable: true,
  value: {
    getItem: vi.fn((key: string) => storage.get(key) ?? null),
    setItem: vi.fn((key: string, value: string) => {
      storage.set(key, value);
    }),
    removeItem: vi.fn((key: string) => {
      storage.delete(key);
    }),
    clear: vi.fn(() => {
      storage.clear();
    }),
  },
});

function mockDirectDistribution(update: AppUpdateInfo | null = null): void {
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_distribution_info") return direct;
    if (command === "get_current_recording_state") return { state: "idle" };
    if (command === "check_for_app_update") return update;
    if (command === "restart_after_update") return restartAfterUpdate();
    return undefined;
  });
}

describe("UpdateService stale-offer recovery", () => {
  let service: UpdateService;

  beforeEach(() => {
    storage.clear();
    vi.clearAllMocks();
    mockDirectDistribution();
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    service = UpdateService.getInstance();
  });

  it("refreshes a stale cached offer and re-prompts with the newer version", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    const freshOffer: AppUpdateInfo = { version: "2.2.0-beta.10", body: "", channel: "beta" };
    let currentOffer: AppUpdateInfo = staleOffer;
    const installedVersions: string[] = [];

    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") return currentOffer;
      if (command === "get_current_recording_state") return { state: "idle" };
      if (command === "restart_after_update") return restartAfterUpdate();
      if (command === "install_app_update") {
        const expected = (args as { expectedVersion: string }).expectedVersion;
        if (expected !== currentOffer.version) {
          throw `Available update changed from ${expected} to ${currentOffer.version}; check again before installing`;
        }
        installedVersions.push(expected);
        return undefined;
      }
      return undefined;
    });

    await service.checkNow();
    expect(service.getStatus().available).toEqual(staleOffer);

    currentOffer = freshOffer;
    vi.mocked(message).mockResolvedValue("Update");

    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(2);
    expect(vi.mocked(message).mock.calls[0][0]).toContain("2.2.0-beta.8");
    expect(vi.mocked(message).mock.calls[1][0]).toContain("2.2.0-beta.10");
    expect(installedVersions).toEqual(["2.2.0-beta.10"]);
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.info).toHaveBeenCalledWith("Update 2.2.0-beta.10 is now available.");
    expect(service.getStatus()).toMatchObject({
      install: "restart_pending",
      restartVersion: "2.2.0-beta.10",
      available: null,
    });
  });

  it("keeps the refreshed version available if the user cancels the re-prompt", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    const freshOffer: AppUpdateInfo = { version: "2.2.0-beta.10", body: "", channel: "beta" };
    let currentOffer: AppUpdateInfo = staleOffer;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") return currentOffer;
      if (command === "install_app_update") {
        throw "Available update changed from 2.2.0-beta.8 to 2.2.0-beta.10; check again before installing";
      }
      return undefined;
    });

    await service.checkNow();
    currentOffer = freshOffer;
    vi.mocked(message).mockResolvedValueOnce("Update").mockResolvedValueOnce("Cancel");

    await service.promptInstall();

    expect(service.getStatus()).toMatchObject({ install: "idle", available: freshOffer });
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("clears the dead stale offer if refreshing after a version change fails", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    let failCheck = false;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") {
        if (failCheck) throw new Error("offline");
        return staleOffer;
      }
      if (command === "install_app_update") {
        throw "Available update changed from 2.2.0-beta.8 to 2.2.0-beta.10; check again before installing";
      }
      return undefined;
    });

    await service.checkNow();
    failCheck = true;
    vi.mocked(message).mockResolvedValue("Update");

    await service.promptInstall();

    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "error",
    });
    expect(toast.error).toHaveBeenCalledWith(
      "A newer update is available, but checking for it failed. Try again.",
    );
  });

  it("stops after one automatic re-prompt if the available version changes twice", async () => {
    const offers: AppUpdateInfo[] = [
      { version: "2.2.0-beta.8", body: "", channel: "beta" },
      { version: "2.2.0-beta.10", body: "", channel: "beta" },
      { version: "2.2.0-beta.11", body: "", channel: "beta" },
    ];
    let checkIndex = 0;

    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update")
        return offers[Math.min(checkIndex++, offers.length - 1)];
      if (command === "install_app_update") {
        const expected = (args as { expectedVersion: string }).expectedVersion;
        const next = expected === "2.2.0-beta.8" ? "2.2.0-beta.10" : "2.2.0-beta.11";
        throw `Available update changed from ${expected} to ${next}; check again before installing`;
      }
      return undefined;
    });

    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Update");

    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(2);
    expect(service.getStatus()).toMatchObject({ install: "idle", available: offers[2] });
    expect(toast.info).toHaveBeenCalledWith(
      "Update 2.2.0-beta.11 is now available. Try installing again.",
    );
  });

  it("clears the cached offer when install reports no update is currently available", async () => {
    mockDirectDistribution(beta);
    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Update");
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "install_app_update") throw "No update is currently available";
      return undefined;
    });

    await service.promptInstall();

    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.info).toHaveBeenCalledWith("You're on the latest version!");
  });

  it("aborts install cleanly if the update channel changes while the confirmation dialog is open", async () => {
    mockDirectDistribution(beta);
    await service.initialize(
      testSettings({ update_channel: "beta", check_updates_automatically: false }),
    );
    await service.checkNow();

    let resolveDialog!: (choice: string) => void;
    vi.mocked(message).mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          resolveDialog = resolve;
        }),
    );

    const installing = service.promptInstall();
    await vi.waitFor(() => expect(service.getStatus().install).toBe("prompting"));

    service.notifyChannelChanged("stable");
    resolveDialog("Update");
    await installing;

    expect(invoke).not.toHaveBeenCalledWith("install_app_update", expect.anything());
    expect(service.getStatus()).toMatchObject({ install: "idle", available: null });
  });

  it("invalidates an in-flight stale check when install reports no update is available", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    let resolveInFlightCheck!: (value: AppUpdateInfo | null) => void;
    let checkCount = 0;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") {
        checkCount += 1;
        if (checkCount === 1) return staleOffer;
        return new Promise<AppUpdateInfo | null>((resolve) => {
          resolveInFlightCheck = resolve;
        });
      }
      if (command === "install_app_update") throw "No update is currently available";
      return undefined;
    });

    await service.checkNow();
    const staleCheck = service.checkNow();
    await vi.waitFor(() => expect(checkCount).toBe(2));

    vi.mocked(message).mockResolvedValue("Update");
    await service.promptInstall();
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });

    resolveInFlightCheck(staleOffer);
    await staleCheck;
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });

    await service.checkForUpdatesInBackground();
    expect(checkCount).toBe(2);
  });

  it("invalidates an in-flight stale check during version-changed recovery and uses the fresh check", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    const freshOffer: AppUpdateInfo = { version: "2.2.0-beta.10", body: "", channel: "beta" };
    let resolveStaleCheck!: (value: AppUpdateInfo | null) => void;
    let checkCount = 0;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") {
        checkCount += 1;
        if (checkCount === 1) return staleOffer;
        if (checkCount === 2) {
          return new Promise<AppUpdateInfo | null>((resolve) => {
            resolveStaleCheck = resolve;
          });
        }
        return freshOffer;
      }
      if (command === "install_app_update") {
        throw "Available update changed from 2.2.0-beta.8 to 2.2.0-beta.10; check again before installing";
      }
      return undefined;
    });

    await service.checkNow();
    const staleCheck = service.checkNow();
    await vi.waitFor(() => expect(checkCount).toBe(2));

    vi.mocked(message).mockResolvedValueOnce("Update").mockResolvedValueOnce("Cancel");
    await service.promptInstall();

    expect(checkCount).toBe(3);
    expect(service.getStatus()).toMatchObject({ install: "idle", available: freshOffer });

    resolveStaleCheck(staleOffer);
    await staleCheck;
    expect(service.getStatus()).toMatchObject({ install: "idle", available: freshOffer });
  });

  it("releases install lock cleanly if localStorage fails on unavailable recovery", async () => {
    mockDirectDistribution(beta);
    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Update");
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "install_app_update") throw "No update is currently available";
      return undefined;
    });
    vi.mocked(window.localStorage.setItem).mockImplementationOnce(() => {
      throw new Error("QuotaExceededError");
    });

    await service.promptInstall();

    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });
  });

  it("stops without re-prompting if refresh after version change returns the same version or none", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    let nextCheck: AppUpdateInfo | null = staleOffer;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") return nextCheck;
      if (command === "install_app_update") {
        throw "Available update changed from 2.2.0-beta.8 to 2.2.0-beta.10; check again before installing";
      }
      return undefined;
    });

    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Update");
    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({ install: "idle", available: staleOffer });
    expect(toast.error).toHaveBeenCalledWith("Failed to install update");

    vi.clearAllMocks();
    nextCheck = null;
    vi.mocked(message).mockResolvedValue("Update");
    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });
    expect(toast.info).toHaveBeenCalledWith("You're on the latest version!");
  });

  it("does not re-prompt or overwrite status if the channel changes during stale-offer refresh", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    const freshOffer: AppUpdateInfo = { version: "2.2.0-beta.10", body: "", channel: "beta" };
    let resolveRefresh!: (value: AppUpdateInfo | null) => void;
    let checkCount = 0;

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return direct;
      if (command === "check_for_app_update") {
        checkCount += 1;
        if (checkCount === 1) return staleOffer;
        return new Promise<AppUpdateInfo | null>((resolve) => {
          resolveRefresh = resolve;
        });
      }
      if (command === "install_app_update") {
        throw "Available update changed from 2.2.0-beta.8 to 2.2.0-beta.10; check again before installing";
      }
      return undefined;
    });

    await service.initialize(
      testSettings({ update_channel: "beta", check_updates_automatically: false }),
    );
    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Update");

    const installing = service.promptInstall();
    await vi.waitFor(() => expect(checkCount).toBe(2));

    service.notifyChannelChanged("stable");
    resolveRefresh(freshOffer);
    await installing;

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({ install: "idle", available: null });
  });
});
