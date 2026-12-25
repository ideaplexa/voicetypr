import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toast } from "sonner";
import { showDownloadFailuresOnScreen, useModelManagement } from "./useModelManagement";

const mockInvoke = vi.fn();
const eventHandlers = new Map<string, (payload: unknown) => void | Promise<void>>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => vi.fn()),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  ask: vi.fn(),
}));

vi.mock("sonner", () => ({
  toast: {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
  },
}));

// The real useEventCoordinator returns a stable registerEvent (useCallback).
const stableRegisterEvent = vi.fn(
  async (eventName: string, handler: (payload: unknown) => void | Promise<void>) => {
    eventHandlers.set(eventName, handler);
    return () => {
      eventHandlers.delete(eventName);
    };
  },
);

vi.mock("./useEventCoordinator", () => ({
  useEventCoordinator: () => ({ registerEvent: stableRegisterEvent }),
}));

const parakeetModel = {
  name: "parakeet-tdt-0.6b-v3",
  display_name: "Parakeet V3",
  size: 1,
  url: "",
  sha256: "",
  downloaded: false,
  speed_score: 10,
  accuracy_score: 10,
  recommended: true,
  engine: "parakeet",
};

const emitModelEvent = async (eventName: string, payload: unknown) => {
  const handler = eventHandlers.get(eventName);
  expect(handler).toBeDefined();
  await handler?.(payload);
};

const getDownloadRequestId = (index: number) => {
  const downloadCalls = mockInvoke.mock.calls.filter(([command]) => command === "download_model");
  const payload = downloadCalls[index]?.[1] as { requestId?: string } | undefined;
  const requestId = payload?.requestId;
  expect(requestId).toBeTruthy();
  return requestId as string;
};

describe("useModelManagement", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    eventHandlers.clear();
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") {
        return Promise.resolve({ models: [parakeetModel] });
      }

      if (command === "download_model") {
        return new Promise(() => undefined);
      }

      if (command === "cancel_download") {
        return Promise.resolve(null);
      }

      return Promise.resolve(null);
    });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("refreshes recovered model status without claiming a download completed", async () => {
    let recovered = false;
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") {
        return Promise.resolve({ models: [{ ...parakeetModel, downloaded: recovered }] });
      }
      return Promise.resolve(null);
    });
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => expect(eventHandlers.has("model-downloaded")).toBe(true));

    recovered = true;
    await act(async () => {
      await emitModelEvent("model-downloaded", {
        model: parakeetModel.name,
        engine: "parakeet",
        refreshOnly: true,
      });
    });

    await waitFor(() => expect(result.current.models[parakeetModel.name].downloaded).toBe(true));
    expect(toast.success).not.toHaveBeenCalled();
  });

  it("does not show a downloaded toast when completion arrives after cancellation", async () => {
    const { result } = renderHook(() => useModelManagement());

    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("model-downloaded")).toBe(true);
      expect(eventHandlers.has("download-cancelled")).toBe(true);
    });

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });

    await act(async () => {
      await result.current.cancelDownload("parakeet-tdt-0.6b-v3");
    });

    await act(async () => {
      await emitModelEvent("download-cancelled", { model: "parakeet-tdt-0.6b-v3" });
      await emitModelEvent("model-downloaded", { model: "parakeet-tdt-0.6b-v3" });
    });

    expect(toast.info).toHaveBeenCalledWith("Download cancelled for Parakeet V3");
    expect(toast.success).not.toHaveBeenCalledWith("Parakeet V3 downloaded successfully");
    expect(result.current.downloadProgress).not.toHaveProperty("parakeet-tdt-0.6b-v3");
  });

  it("refreshes committed status after cancellation and late completion", async () => {
    let committed = false;
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") return Promise.resolve({ models: [{ ...parakeetModel, downloaded: committed }] });
      if (command === "download_model") return new Promise(() => undefined);
      return Promise.resolve(null);
    });
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => expect(eventHandlers.has("model-downloaded")).toBe(true));
    await act(async () => { await result.current.downloadModel(parakeetModel.name); });
    const requestId = getDownloadRequestId(0);
    await act(async () => { await result.current.cancelDownload(parakeetModel.name); });
    committed = true;
    await act(async () => {
      await emitModelEvent("model-downloaded", { model: parakeetModel.name, requestId });
    });
    await waitFor(() => expect(result.current.models[parakeetModel.name].downloaded).toBe(true));
    expect(toast.success).not.toHaveBeenCalled();
  });

  it("keeps cancellation active until acknowledgement and ignores stale success", async () => {
    const { result } = renderHook(() => useModelManagement());

    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("model-downloaded")).toBe(true);
      expect(eventHandlers.has("download-cancelled")).toBe(true);
    });

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });
    const cancelledRequestId = getDownloadRequestId(0);

    await act(async () => {
      await result.current.cancelDownload("parakeet-tdt-0.6b-v3");
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });

    expect(mockInvoke.mock.calls.filter(([command]) => command === "download_model")).toHaveLength(
      1,
    );
    expect(toast.info).toHaveBeenCalledWith("Parakeet V3 is already downloading");

    await act(async () => {
      await emitModelEvent("model-downloaded", {
        model: "parakeet-tdt-0.6b-v3",
        requestId: cancelledRequestId,
      });
      await emitModelEvent("download-cancelled", {
        model: "parakeet-tdt-0.6b-v3",
        requestId: cancelledRequestId,
      });
    });

    expect(toast.success).not.toHaveBeenCalledWith("Parakeet V3 downloaded successfully");

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });
    const retryRequestId = getDownloadRequestId(1);

    await act(async () => {
      await emitModelEvent("model-downloaded", {
        model: "parakeet-tdt-0.6b-v3",
        requestId: retryRequestId,
      });
    });

    expect(toast.success).toHaveBeenCalledWith("Parakeet V3 downloaded successfully");
  });

  it("records download errors per model and clears verifying state", async () => {
    const { result } = renderHook(() => useModelManagement());

    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("model-verifying")).toBe(true);
      expect(eventHandlers.has("download-error")).toBe(true);
    });

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });
    const requestId = getDownloadRequestId(0);

    await act(async () => {
      await emitModelEvent("model-verifying", {
        model: "parakeet-tdt-0.6b-v3",
        requestId,
      });
      await emitModelEvent("download-error", {
        model: "parakeet-tdt-0.6b-v3",
        requestId,
        error: "verification_failed",
      });
    });

    expect(result.current.downloadErrors["parakeet-tdt-0.6b-v3"]).toBe("verification_failed");
    expect(result.current.downloadProgress).not.toHaveProperty("parakeet-tdt-0.6b-v3");
    expect(result.current.downloadPhases).not.toHaveProperty("parakeet-tdt-0.6b-v3");
    expect(result.current.verifyingModels.has("parakeet-tdt-0.6b-v3")).toBe(false);
  });

  it("does not let an old verification timer hide a retry progress update", async () => {
    const { result } = renderHook(() => useModelManagement());

    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("model-verifying")).toBe(true);
      expect(eventHandlers.has("download-progress")).toBe(true);
    });

    vi.useFakeTimers();

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });
    const staleRequestId = getDownloadRequestId(0);

    await act(async () => {
      await emitModelEvent("model-verifying", {
        model: "parakeet-tdt-0.6b-v3",
        requestId: staleRequestId,
      });
      await result.current.cancelDownload("parakeet-tdt-0.6b-v3");
      await emitModelEvent("download-cancelled", {
        model: "parakeet-tdt-0.6b-v3",
        requestId: staleRequestId,
      });
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });
    const retryRequestId = getDownloadRequestId(1);

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: "parakeet-tdt-0.6b-v3",
        downloaded: 25,
        total: 100,
        progress: 25,
        requestId: retryRequestId,
        phase: "downloading 1/4",
      });
    });

    expect(result.current.downloadProgress["parakeet-tdt-0.6b-v3"]).toBe(25);

    await act(async () => {
      vi.advanceTimersByTime(500);
    });

    expect(result.current.downloadProgress["parakeet-tdt-0.6b-v3"]).toBe(25);
    expect(result.current.downloadPhases["parakeet-tdt-0.6b-v3"]).toBe("downloading 1/4");
  });

  it("logs a failed download's class, never the path in its error", async () => {
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => undefined);
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") return Promise.resolve({ models: [parakeetModel] });
      if (command === "download_model") {
        return Promise.reject(
          new Error("No space left on device (os error 28): /Users/jane/Library/Models/parakeet"),
        );
      }
      return Promise.resolve(null);
    });
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined());

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });

    await waitFor(() => expect(result.current.downloadErrors["parakeet-tdt-0.6b-v3"]).toBeTruthy());
    const logged = JSON.stringify(consoleError.mock.calls);
    expect(logged).toContain("disk_full");
    expect(logged).not.toContain("/Users/jane");
    consoleError.mockRestore();
  });

  it("does not double-handle a failure delivered via both the command rejection and the download-error event", async () => {
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") {
        return Promise.resolve({ models: [parakeetModel] });
      }
      if (command === "download_model") {
        return Promise.reject(new Error("verification_failed"));
      }
      return Promise.resolve(null);
    });

    const { result } = renderHook(() => useModelManagement());

    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("download-error")).toBe(true);
    });

    await act(async () => {
      await result.current.downloadModel("parakeet-tdt-0.6b-v3");
    });

    const requestId = getDownloadRequestId(0);

    // The command rejection handles the failure first: exactly one error toast.
    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledTimes(1);
    });
    expect(String(vi.mocked(toast.error).mock.calls[0][0])).toContain("Couldn’t finish downloading this model. Try again.");
    expect(String(vi.mocked(toast.error).mock.calls[0][0])).not.toContain("verification_failed");

    // The backend also emits download-error for the SAME request; it must NOT toast again.
    await act(async () => {
      await emitModelEvent("download-error", {
        model: "parakeet-tdt-0.6b-v3",
        requestId,
        error: "verification_failed",
      });
    });

    expect(toast.error).toHaveBeenCalledTimes(1);
    expect(result.current.downloadErrors["parakeet-tdt-0.6b-v3"]).toBeTruthy();
  });

  it("leaves a failed download to the setup screen showing that model, and toasts for any other model or once the screen is gone", async () => {
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => {
      expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined();
      expect(eventHandlers.has("download-error")).toBe(true);
    });
    const failDownload = async (index: number) => {
      await act(async () => {
        await result.current.downloadModel("parakeet-tdt-0.6b-v3");
      });
      await act(async () => {
        await emitModelEvent("download-error", {
          model: "parakeet-tdt-0.6b-v3",
          requestId: getDownloadRequestId(index),
          error: "network_error",
        });
      });
    };

    const releaseOther = showDownloadFailuresOnScreen(["base.en"]);
    await failDownload(0);
    expect(toast.error).toHaveBeenCalledTimes(1);
    releaseOther();

    const release = showDownloadFailuresOnScreen(["parakeet-tdt-0.6b-v3"]);
    try {
      await failDownload(1);
      expect(result.current.downloadErrors["parakeet-tdt-0.6b-v3"]).toBe("network_error");
      expect(toast.error).toHaveBeenCalledTimes(1);
    } finally {
      release();
    }

    await failDownload(2);
    expect(toast.error).toHaveBeenCalledTimes(2);
  });

  it("keeps a rejected download start off the toasts while setup shows it", async () => {
    mockInvoke.mockImplementation((command: string) => {
      if (command === "get_model_status") {
        return Promise.resolve({ models: [parakeetModel] });
      }
      if (command === "download_model") {
        return Promise.reject(new Error("network_error"));
      }
      return Promise.resolve(null);
    });
    const release = showDownloadFailuresOnScreen(["parakeet-tdt-0.6b-v3"]);
    try {
      const { result } = renderHook(() => useModelManagement());
      await waitFor(() => expect(result.current.models["parakeet-tdt-0.6b-v3"]).toBeDefined());
      await act(async () => {
        await result.current.downloadModel("parakeet-tdt-0.6b-v3");
      });
      await waitFor(() => expect(result.current.downloadErrors["parakeet-tdt-0.6b-v3"]).toBeTruthy());
      expect(toast.error).not.toHaveBeenCalled();
    } finally {
      release();
    }
  });

  it("keeps the downloadPhases reference when repeated ticks repeat the phase", async () => {
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => expect(eventHandlers.has("download-progress")).toBe(true));

    await act(async () => {
      await result.current.downloadModel(parakeetModel.name);
    });
    const requestId = getDownloadRequestId(0);

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: parakeetModel.name,
        downloaded: 20,
        total: 100,
        progress: 20,
        requestId,
        phase: "downloading 1/4",
      });
    });
    const phases = result.current.downloadPhases;
    const progressBefore = result.current.progressStore.get();

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: parakeetModel.name,
        downloaded: 20,
        total: 100,
        progress: 20,
        requestId,
        phase: "downloading 1/4",
      });
    });

    expect(result.current.progressStore.get()).toBe(progressBefore);

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: parakeetModel.name,
        downloaded: 21,
        total: 100,
        progress: 21,
        requestId,
        phase: "downloading 1/4",
      });
    });

    expect(result.current.downloadProgress[parakeetModel.name]).toBe(21);
    expect(result.current.downloadPhases).toBe(phases);
  });

  it("updates downloadPhases when the phase changes", async () => {
    const { result } = renderHook(() => useModelManagement());
    await waitFor(() => expect(eventHandlers.has("download-progress")).toBe(true));

    await act(async () => {
      await result.current.downloadModel(parakeetModel.name);
    });
    const requestId = getDownloadRequestId(0);

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: parakeetModel.name,
        downloaded: 20,
        total: 100,
        progress: 20,
        requestId,
        phase: "downloading 1/4",
      });
    });
    const phases = result.current.downloadPhases;

    await act(async () => {
      await emitModelEvent("download-progress", {
        model: parakeetModel.name,
        downloaded: 21,
        total: 100,
        progress: 21,
        requestId,
        phase: "downloading 2/4",
      });
    });

    expect(result.current.downloadPhases).not.toBe(phases);
    expect(result.current.downloadPhases[parakeetModel.name]).toBe("downloading 2/4");
  });

});
