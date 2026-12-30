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
    vi.mocked(window.localStorage.setItem).mockImplementation((key: string, value: string) => {
      storage.set(key, value);
    });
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
    vi.mocked(message).mockResolvedValue("Install and restart");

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
    vi.mocked(message).mockResolvedValueOnce("Install and restart").mockResolvedValueOnce("Cancel");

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
    vi.mocked(message).mockResolvedValue("Install and restart");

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
    vi.mocked(message).mockResolvedValue("Install and restart");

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
    vi.mocked(message).mockResolvedValue("Install and restart");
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

    vi.mocked(message).mockResolvedValue("Install and restart");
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

    vi.mocked(message).mockResolvedValueOnce("Install and restart").mockResolvedValueOnce("Cancel");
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
    vi.mocked(message).mockResolvedValue("Install and restart");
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

  it("clears the rejected offer without re-prompting if refresh returns the same version, and clears on null", async () => {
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
    vi.mocked(message).mockResolvedValue("Install and restart");
    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "error",
    });
    expect(toast.error).toHaveBeenCalledWith(
      "A newer update is available, but checking for it returned the old version. Try again shortly.",
    );

    // Seed the offer again and verify refresh returning null clears to current.
    vi.clearAllMocks();
    nextCheck = staleOffer;
    await service.checkNow();
    nextCheck = null;
    vi.mocked(message).mockResolvedValue("Install and restart");
    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "current",
    });
    expect(toast.info).toHaveBeenCalledWith("You're on the latest version!");
  });

  it("does not leak checking=true when a check is invalidated before check_for_app_update starts", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
    let resolveDistribution!: (info: typeof direct) => void;
    let rejectInstall!: (reason?: unknown) => void;
    let checkCalls = 0;

    // Seed an available offer first on a fresh instance, then reset distribution cache via a fresh instance
    // where usesStoreUpdates() is still pending when a tray check overlaps an unavailable install.
    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "get_distribution_info") {
        return new Promise<typeof direct>((resolve) => {
          resolveDistribution = resolve;
        });
      }
      if (command === "check_for_app_update") {
        checkCalls += 1;
        return Promise.resolve(staleOffer);
      }
      if (command === "install_app_update") {
        return new Promise<void>((_, reject) => {
          rejectInstall = reject;
        });
      }
      return Promise.resolve(undefined);
    });

    // Put the service in the state where an offer exists and an install starts before distribution info resolves.
    // @ts-expect-error seeding cached offer for pre-check invalidation race
    service.setStatus({ available: staleOffer });
    vi.mocked(message).mockResolvedValue("Install and restart");

    const installing = service.promptInstall();
    await vi.waitFor(() => expect(service.getStatus().install).toBe("installing"));

    // checkNow enters runCheck() and pauses at await this.usesStoreUpdates() before checking=true.
    const pendingCheck = service.checkNow();
    await vi.waitFor(() => expect(resolveDistribution).toBeTypeOf("function"));

    rejectInstall("No update is currently available");
    await installing;

    // Now distribution info resolves for the invalidated check: it must exit cleanly without sticking checking=true.
    resolveDistribution(direct);
    await pendingCheck;

    expect(checkCalls).toBe(0);
    expect(service.getStatus()).toMatchObject({
      checking: false,
      available: null,
      install: "idle",
      result: "current",
    });
  });

  it("still publishes and re-prompts the refreshed offer if localStorage fails during runCheck", async () => {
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
    vi.mocked(window.localStorage.setItem).mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    vi.mocked(message).mockResolvedValueOnce("Install and restart").mockResolvedValueOnce("Cancel");

    await service.promptInstall();

    expect(message).toHaveBeenCalledTimes(2);
    expect(vi.mocked(message).mock.calls[1][0]).toContain("2.2.0-beta.10");
    expect(service.getStatus()).toMatchObject({
      checking: false,
      install: "idle",
      available: freshOffer,
      result: "current",
    });
    expect(toast.error).not.toHaveBeenCalled();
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
    vi.mocked(message).mockResolvedValue("Install and restart");

    const installing = service.promptInstall();
    await vi.waitFor(() => expect(checkCount).toBe(2));

    service.notifyChannelChanged("stable");
    resolveRefresh(freshOffer);
    await installing;

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({ install: "idle", available: null });
  });

  it("ignores a concurrent tray manual check during stale-offer recovery and never re-prompts a rejected version", async () => {
    const staleOffer: AppUpdateInfo = { version: "2.2.0-beta.8", body: "", channel: "beta" };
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

    await service.checkNow();
    vi.mocked(message).mockResolvedValue("Install and restart");

    const installing = service.promptInstall();
    await vi.waitFor(() => expect(checkCount).toBe(2));

    // Tray "Check for Updates" triggers while recovery is awaiting the refresh check.
    const trayCheck = service.checkForUpdatesManually();
    resolveRefresh(staleOffer);
    await Promise.all([installing, trayCheck]);

    expect(message).toHaveBeenCalledTimes(1);
    expect(service.getStatus()).toMatchObject({
      install: "idle",
      available: null,
      result: "error",
    });
  });
});
