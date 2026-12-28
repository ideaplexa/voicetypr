import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { message } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { toast } from "sonner";

// Mock Tauri plugins before importing the module under test

vi.mock("@tauri-apps/plugin-process", () => ({
  relaunch: vi.fn(),
}));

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
import { sendNotification, isPermissionGranted } from "@tauri-apps/plugin-notification";
import type { DistributionInfo } from "@/types/distribution";
import type { AppSettings } from "@/types";

const JUST_UPDATED_KEY = "just_updated_version";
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
    if (command === "get_distribution_info") {
      return {
        channel: "direct",
        is_store_install: false,
        package_family_name: null,
      };
    }

    if (command === "get_current_recording_state") {
      return { state: "idle" };
    }

    if (command === "check_for_app_update") {
      return update;
    }

    if (command === "install_app_update") {
      return undefined;
    }
    if (command === "restart_after_update") return restartAfterUpdate();

    return undefined;
  });
}
describe("UpdateService version marker", () => {
  let service: UpdateService;

  beforeEach(() => {
    storage.clear();
    vi.clearAllMocks();
    mockDirectDistribution();
    // Get a fresh instance per test to reset internal state
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    service = UpdateService.getInstance();
  });

  it("stores version after update install", () => {
    const version = "1.12.1";
    localStorage.setItem(JUST_UPDATED_KEY, version);

    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBe(version);
  });

  it("getJustUpdatedVersion returns and clears marker (one-shot)", () => {
    const version = "2.0.0";
    localStorage.setItem(JUST_UPDATED_KEY, version);

    const result = service.getJustUpdatedVersion();

    expect(result).toBe("2.0.0");
    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBeNull();

    // Second call returns null — marker was consumed
    const result2 = service.getJustUpdatedVersion();
    expect(result2).toBeNull();
  });

  it("returns null when no update marker exists", () => {
    const result = service.getJustUpdatedVersion();

    expect(result).toBeNull();
  });

  it("multiple stores only keep the latest version", () => {
    localStorage.setItem(JUST_UPDATED_KEY, "1.0.0");
    localStorage.setItem(JUST_UPDATED_KEY, "1.12.1");
    localStorage.setItem(JUST_UPDATED_KEY, "2.0.0");

    const result = service.getJustUpdatedVersion();
    expect(result).toBe("2.0.0");
  });

  it("version marker survives simulated crash (persists in localStorage)", () => {
    const version = "1.12.1";
    localStorage.setItem(JUST_UPDATED_KEY, version);

    // Simulate app crash: create a fresh service instance
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    const freshService = UpdateService.getInstance();

    const result = freshService.getJustUpdatedVersion();
    expect(result).toBe("1.12.1");
  });
});

describe("UpdateService update checks", () => {
  let service: UpdateService;

  beforeEach(() => {
    storage.clear();
    vi.clearAllMocks();
    mockDirectDistribution();
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    service = UpdateService.getInstance();
  });

  it("never includes manifest notes in the short, three-button prompt", async () => {
    const body = "# Full release\n\n" + "PRIVATE_MANIFEST_BODY ".repeat(1000);
    mockDirectDistribution({ version: "2.1.0-beta.6", body, channel: "beta" });
    vi.mocked(message).mockResolvedValue("Cancel");
    await service.checkForUpdatesManually();
    expect(message).toHaveBeenCalledWith(
      "Voicetypr 2.1.0-beta.6 is available.\n\nDownload and install it now? The app will restart when recording ends.",
      { title: "Update Available", kind: "info", buttons: { yes: "Update", no: "View notes", cancel: "Cancel" } },
    );
    expect(vi.mocked(message).mock.calls[0][0]).not.toContain("PRIVATE_MANIFEST_BODY");
    expect(service.getStatus().install).toBe("idle");
  });

  it.each(["2.1.0-beta.6", "v2.1.0-beta.6"])(
    "View notes opens the release page externally without installing %s",
    async (version) => {
      mockDirectDistribution({ version, body: "- Highlights", channel: "beta" });
      vi.mocked(message).mockResolvedValue("View notes");
      await service.checkForUpdatesManually();
      expect(invoke).toHaveBeenCalledWith("plugin:opener|open_url", {
        url: "https://github.com/ideaplexa/voicetypr/releases/tag/v2.1.0-beta.6", with: null,
      });
      expect(invoke).not.toHaveBeenCalledWith("install_app_update", expect.anything());
      expect(service.getStatus()).toMatchObject({ install: "idle", available: { version } });
    },
  );

  it("a failed browser launch keeps the update available and reports a friendly error", async () => {
    mockDirectDistribution({ version: "2.1.0-beta.6", body: "", channel: "beta" });
    await service.checkNow();
    vi.mocked(message).mockResolvedValue("View notes");
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "plugin:opener|open_url") throw new Error("opener unavailable");
      return undefined;
    });
    await service.promptInstall();
    expect(toast.error).toHaveBeenCalledWith("Couldn't open the release page. Please try again.");
    expect(service.getStatus()).toMatchObject({ install: "idle", available: { version: "2.1.0-beta.6" } });
    expect(invoke).not.toHaveBeenCalledWith("install_app_update", expect.anything());
  });

  // Both macOS Escape and Windows TaskDialog IDCANCEL resolve to the cancel caption.
  it.each(["Cancel", "Later", "No", "Yes"])("does not install on dismissal or an unexpected result: %s", async (choice) => {
    mockDirectDistribution({ version: "2.1.0-beta.6", body: "", channel: "beta" });
    vi.mocked(message).mockResolvedValue(choice);
    await service.checkForUpdatesManually();
    expect(invoke).not.toHaveBeenCalledWith("install_app_update", expect.anything());
    expect(service.getStatus()).toMatchObject({ install: "idle", available: { version: "2.1.0-beta.6" } });
  });

  it("clears the prompt lock if the native message fails", async () => {
    mockDirectDistribution({ version: "2.1.0-beta.6", body: "", channel: "beta" });
    vi.mocked(message).mockRejectedValueOnce(new Error("dialog failed"));
    await service.checkForUpdatesManually();
    expect(service.getStatus().install).toBe("idle");
    vi.mocked(message).mockResolvedValue("Cancel");
    await service.promptInstall();
    expect(message).toHaveBeenCalledTimes(2);
  });

  it("initializes background checks by default without installing updates", async () => {
    await service.initialize(testSettings());

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(1);
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "install_app_update"),
    ).toHaveLength(0);
  });

  it("background checks notify without installing updates", async () => {
    vi.mocked(isPermissionGranted).mockResolvedValue(true);
    mockDirectDistribution({
      version: "2.0.0",
      body: "Release notes",
      channel: "stable",
    });

    await service.initialize(testSettings({ check_updates_automatically: true }));

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(1);
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "install_app_update"),
    ).toHaveLength(0);
    expect(toast.info).toHaveBeenCalledWith(
      "Update 2.0.0 is available. Open Settings to install it.",
    );
    expect(sendNotification).toHaveBeenCalledWith({
      title: "Update Available",
      body: "Voicetypr 2.0.0 is ready to install from Settings.",
    });
    expect(message).not.toHaveBeenCalled();
  });

  it("checkNow reports status quietly, then promptInstall opens the existing dialog", async () => {
    const update = { version: "2.0.0-beta.3", body: "Notes", channel: "beta" } as AppUpdateInfo;
    mockDirectDistribution(update);
    vi.mocked(message).mockResolvedValue("Cancel");
    const seen: boolean[] = [];
    service.subscribe(() => seen.push(service.getStatus().checking));

    const status = await service.checkNow();

    expect(seen[0]).toBe(true);
    expect(status).toMatchObject({ checking: false, available: update, result: "current" });
    expect(toast.info).not.toHaveBeenCalled();
    expect(message).not.toHaveBeenCalled();
    await service.promptInstall();
    expect(message).toHaveBeenCalledOnce();
  });

  it("checkNow says current when there is no update and error when the check fails", async () => {
    mockDirectDistribution(null);
    expect(await service.checkNow()).toMatchObject({ available: null, result: "current" });
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") return { channel: "direct", is_store_install: false, package_family_name: null };
      throw new Error("offline");
    });
    expect(await service.checkNow()).toMatchObject({ checking: false, result: "error" });
  });

  it("manual checks still ask before installing", async () => {
    mockDirectDistribution({
      version: "2.0.0-beta.1",
      body: "Beta notes",
      channel: "beta",
    });
    vi.mocked(message).mockResolvedValue("Cancel");

    await service.checkForUpdatesManually();

    expect(message).toHaveBeenCalled();
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "install_app_update"),
    ).toHaveLength(0);
  });

  it("installs the exact version confirmed by the user", async () => {
    mockDirectDistribution({
      version: "2.0.0-beta.2",
      body: "Beta notes",
      channel: "beta",
    });
    vi.mocked(message).mockResolvedValue("Update");

    await service.checkForUpdatesManually();

    expect(invoke).toHaveBeenCalledWith("install_app_update", {
      expectedVersion: "2.0.0-beta.2",
    });
  });

  it("preserves the update marker when automatic relaunch fails", async () => {
    mockDirectDistribution({
      version: "2.0.0-beta.3",
      body: "Beta notes",
      channel: "beta",
    });
    vi.mocked(message).mockResolvedValue("Update");
    restartAfterUpdate.mockRejectedValueOnce(new Error("relaunch failed"));

    await service.checkForUpdatesManually();
    expect(restartAfterUpdate).toHaveBeenCalledTimes(1);
    expect(relaunch).not.toHaveBeenCalled();

    expect(invoke).toHaveBeenCalledWith("install_app_update", {
      expectedVersion: "2.0.0-beta.3",
    });
    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBe("2.0.0-beta.3");
    expect(service.getJustUpdatedVersion()).toBeNull();
    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBe("2.0.0-beta.3");

    // A fresh service instance represents the post-restart process and consumes the marker.
    // @ts-expect-error accessing private static for test isolation
    UpdateService.instance = undefined;
    const freshService = UpdateService.getInstance();
    expect(freshService.getJustUpdatedVersion()).toBe("2.0.0-beta.3");
    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBeNull();
  });

  it("deduplicates concurrent distribution info requests", async () => {
    let resolveDistribution!: (info: DistributionInfo) => void;
    const distributionInfoPromise = new Promise<DistributionInfo>((resolve) => {
      resolveDistribution = resolve;
    });

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") {
        return distributionInfoPromise;
      }

      return { state: "idle" };
    });

    const settings: AppSettings = {
      hotkey: "CommandOrControl+Shift+Space",
      current_model: "base.en",
      speech_language: "en",
      theme: "system",
      check_updates_automatically: false,
    };
    const first = service.initialize(settings);
    const second = service.initialize(settings);

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "get_distribution_info"),
    ).toHaveLength(1);

    resolveDistribution({
      channel: "direct",
      is_store_install: false,
      package_family_name: null,
    });

    await Promise.all([first, second]);
  });

  it("holds update-check lock while distribution info is pending", async () => {
    let resolveDistribution!: (info: DistributionInfo) => void;
    const distributionInfoPromise = new Promise<DistributionInfo>((resolve) => {
      resolveDistribution = resolve;
    });

    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") {
        return distributionInfoPromise;
      }

      if (command === "check_for_app_update") {
        return null;
      }

      return { state: "idle" };
    });

    const backgroundCheck = service.checkForUpdatesInBackground();
    const manualCheck = service.checkForUpdatesManually();

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(0);

    resolveDistribution({
      channel: "direct",
      is_store_install: false,
      package_family_name: null,
    });

    await Promise.all([backgroundCheck, manualCheck]);

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(1);
  });

  describe("channel changes, installs and shared checks", () => {
    const beta = { version: "2.1.0-beta.6", body: "Notes", channel: "beta" } as AppUpdateInfo;
    const direct = { channel: "direct", is_store_install: false, package_family_name: null };
    function deferredCheck() {
      const resolvers: Array<(value: AppUpdateInfo | null) => void> = [];
      vi.mocked(invoke).mockImplementation(async (command) => {
        if (command === "get_distribution_info") return direct;
        if (command === "check_for_app_update")
          return new Promise<AppUpdateInfo | null>((resolve) => resolvers.push(resolve));
        return { state: "idle" };
      });
      return resolvers;
    }

    it("publishes a null result so a Beta offer disappears when Stable has nothing", async () => {
      mockDirectDistribution(beta);
      await service.checkNow();
      expect(service.getStatus().available).toEqual(beta);
      mockDirectDistribution(null);
      await service.checkNow();
      expect(service.getStatus()).toMatchObject({ available: null, result: "current" });
    });

    it("a channel change clears the offer and drops a check started under the old channel", async () => {
      mockDirectDistribution(beta);
      await service.initialize(testSettings({ update_channel: "beta", check_updates_automatically: false }));
      await service.checkNow();
      expect(service.getStatus().available).toEqual(beta);

      const resolvers = deferredCheck();
      const old = service.checkNow();
      await vi.waitFor(() => expect(resolvers).toHaveLength(1));
      service.notifyChannelChanged("stable");
      expect(service.getStatus()).toMatchObject({ available: null, checking: false, result: "idle" });

      const fresh = service.checkNow();
      await vi.waitFor(() => expect(resolvers).toHaveLength(2));
      resolvers[0](beta); // the stale Beta answer arrives late
      await old;
      expect(service.getStatus().available).toBeNull();
      resolvers[1](null);
      await fresh;
      expect(service.getStatus()).toMatchObject({ available: null, checking: false, result: "current" });
    });

    it("joins an in-flight check instead of returning a half-finished snapshot", async () => {
      const resolvers = deferredCheck();
      const background = service.checkForUpdatesInBackground();
      await vi.waitFor(() => expect(resolvers).toHaveLength(1));
      let settled = false;
      const click = service.checkNow().then((status) => {
        settled = true;
        return status;
      });
      await Promise.resolve();
      expect(settled).toBe(false);
      expect(service.getStatus()).toMatchObject({ checking: true, result: "idle" });
      resolvers[0](null);
      expect(await click).toMatchObject({ checking: false, result: "current" });
      await background;
      expect(resolvers).toHaveLength(1);
    });

    it("a joined check that fails reports an error, never current", async () => {
      let reject: (error: Error) => void = () => {};
      vi.mocked(invoke).mockImplementation(async (command) => {
        if (command === "get_distribution_info") return direct;
        if (command === "check_for_app_update") return new Promise((_, r) => { reject = r; });
        return undefined;
      });
      const background = service.checkForUpdatesInBackground();
      await vi.waitFor(() => expect(service.getStatus().checking).toBe(true));
      const click = service.checkNow();
      reject(new Error("offline"));
      expect(await click).toMatchObject({ checking: false, result: "error" });
      await background;
    });

    it("never starts a second install while one is prompting or installing", async () => {
      mockDirectDistribution(beta);
      await service.checkNow();
      let answer: (choice: string) => void = () => {};
      vi.mocked(message).mockImplementation(() => new Promise<string>((resolve) => { answer = resolve; }));
      const first = service.promptInstall();
      await vi.waitFor(() => expect(service.getStatus().install).toBe("prompting"));
      await service.promptInstall();
      expect(message).toHaveBeenCalledTimes(1);

      let finish: () => void = () => {};
      vi.mocked(invoke).mockImplementation(async (command) => {
        if (command === "install_app_update") return new Promise<void>((resolve) => { finish = resolve; });
        if (command === "get_current_recording_state") return { state: "recording" };
        return direct;
      });
      answer("Update");
      await vi.waitFor(() => expect(service.getStatus().install).toBe("installing"));
      await service.promptInstall();
      expect(message).toHaveBeenCalledTimes(1);
      finish();
      await first;
      expect(vi.mocked(invoke).mock.calls.filter(([c]) => c === "install_app_update")).toHaveLength(1);
    });

    it("after a successful install the offer becomes restart pending, with a restart action", async () => {
      mockDirectDistribution(beta);
      await service.checkNow();
      vi.mocked(message).mockResolvedValue("Update");
      service.setSessionActive(true);
      vi.mocked(invoke).mockImplementation(async (command) =>
        command === "get_current_recording_state" ? { state: "recording" } : command === "get_distribution_info" ? direct : undefined,
      );
      await service.promptInstall();
      expect(service.getStatus()).toMatchObject({ install: "restart_pending", restartVersion: beta.version, available: null });
      expect(relaunch).not.toHaveBeenCalled();
      expect(invoke).not.toHaveBeenCalledWith("restart_after_update");
      // A later check must not bring the offer back.
      mockDirectDistribution(beta);
      await service.checkNow();
      expect(service.getStatus().available).toBeNull();
      await service.restartNow();
      expect(restartAfterUpdate).toHaveBeenCalledTimes(1);
      expect(relaunch).not.toHaveBeenCalled();
    });

    it("keeps the installed update on a failed state read and retries the guarded restart once", async () => {
      mockDirectDistribution(beta);
      await service.checkNow();
      vi.mocked(message).mockResolvedValue("Update");
      vi.mocked(invoke).mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("state unavailable"));
      await service.promptInstall();
      expect(invoke).toHaveBeenLastCalledWith("get_current_recording_state");
      expect(relaunch).not.toHaveBeenCalled();
      expect(restartAfterUpdate).not.toHaveBeenCalled();
      expect(service.getStatus().install).toBe("restart_pending");
      await Promise.all([service.restartNow(), service.restartNow()]);
      expect(restartAfterUpdate).toHaveBeenCalledTimes(1);
      expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "install_app_update")).toHaveLength(1);
    });

    it("a failed install returns to idle and keeps the offer", async () => {
      mockDirectDistribution(beta);
      await service.checkNow();
      vi.mocked(message).mockResolvedValue("Update");
      vi.mocked(invoke).mockImplementation(async (command) => {
        if (command === "install_app_update") throw new Error("boom");
        return command === "get_distribution_info" ? direct : undefined;
      });
      await service.promptInstall();
      expect(service.getStatus()).toMatchObject({ install: "idle", available: beta });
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

      // A newer beta ships before the user clicks Install.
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
        if (command === "check_for_app_update") return offers[Math.min(checkIndex++, offers.length - 1)];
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
      await service.initialize(testSettings({ update_channel: "beta", check_updates_automatically: false }));
      await service.checkNow();

      let resolveDialog!: (choice: string) => void;
      vi.mocked(message).mockImplementation(
        () => new Promise<string>((resolve) => { resolveDialog = resolve; }),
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

      // Late resolution of the superseded check must not resurrect the dead offer.
      resolveInFlightCheck(staleOffer);
      await staleCheck;
      expect(service.getStatus()).toMatchObject({
        install: "idle",
        available: null,
        result: "current",
      });

      // Last-check timestamp was recorded so a background check skips within 24 h.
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

      await service.initialize(testSettings({ update_channel: "beta", check_updates_automatically: false }));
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

  it("skips direct updater checks for Microsoft Store installs", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "get_distribution_info") {
        return {
          channel: "store_msix",
          is_store_install: true,
          package_family_name: "Ideaplexa.Voicetypr_12345",
        };
      }

      return { state: "idle" };
    });

    await service.initialize({
      hotkey: "CommandOrControl+Shift+Space",
      current_model: "base.en",
      speech_language: "en",
      theme: "system",
    });

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(0);

    await service.checkForUpdatesManually();

    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_for_app_update"),
    ).toHaveLength(0);
    expect(toast.info).toHaveBeenCalledWith("Updates are handled by Microsoft Store");

    localStorage.setItem(JUST_UPDATED_KEY, "1.12.5");
    expect(service.getJustUpdatedVersion()).toBeNull();
    expect(localStorage.getItem(JUST_UPDATED_KEY)).toBeNull();
  });
});
