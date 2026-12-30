import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useKeptRecordings } from "./useKeptRecordings";
import { useAccessibilityPermission } from "./useAccessibilityPermission";
import type { KeptRecording } from "@/lib/home-needs";

const { invokeMock, listeners } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listeners: new Map<string, Set<(event: { payload: unknown }) => void>>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (eventName: string, cb: (event: { payload: unknown }) => void) => {
    const set = listeners.get(eventName) ?? new Set();
    set.add(cb);
    listeners.set(eventName, set);
    return () => {
      set.delete(cb);
    };
  }),
}));

function setDocumentHidden(hidden: boolean) {
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hidden,
  });
}

function makeKept(id: string, remaining_ms = 600_000): KeptRecording {
  return {
    id,
    engine_short: "Whisper",
    alt_engine_short: null,
    alt_engine_id: null,
    remaining_ms,
    busy: false,
  };
}

describe("idle visibility-aware polling", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.clearAllMocks();
    listeners.clear();
    setDocumentHidden(false);
  });

  afterEach(() => {
    setDocumentHidden(false);
    vi.useRealTimers();
  });

  it("useKeptRecordings does not poll when empty or hidden, refreshes on backend events, and preserves reference on unchanged lists", async () => {
    let list: KeptRecording[] = [];
    invokeMock.mockImplementation(async (cmd: string) =>
      cmd === "list_kept_dictations" ? list.map((item) => ({ ...item })) : null,
    );

    const { result, unmount } = renderHook(() => useKeptRecordings());
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeMock).toHaveBeenCalledTimes(1);

    // Empty list: advancing timers should not poll at all
    await act(async () => {
      await vi.advanceTimersByTimeAsync(20_000);
    });
    expect(invokeMock).toHaveBeenCalledTimes(1);

    // Backend event triggers refresh and populates kept list
    list = [makeKept("clip-1", 600_000)];
    await act(async () => {
      for (const cb of listeners.get("dictation-recovery") ?? []) {
        cb({ payload: {} });
      }
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current.kept).toHaveLength(1);
    const firstArrayRef = result.current.kept;

    // Returning identical logical data preserves the array reference
    await act(async () => {
      result.current.refresh();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(result.current.kept).toBe(firstArrayRef);

    // Hiding the document pauses countdown polling completely
    setDocumentHidden(true);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    invokeMock.mockClear();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(invokeMock).not.toHaveBeenCalled();

    // Returning to visible triggers an immediate refresh
    setDocumentHidden(false);
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeMock).toHaveBeenCalledWith("list_kept_dictations");

    unmount();
  });

  it("useAccessibilityPermission pauses polling when hidden and re-checks when visible again", async () => {
    invokeMock.mockResolvedValue(false);
    const { unmount } = renderHook(() => useAccessibilityPermission({ checkOnMount: true }));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(invokeMock).toHaveBeenCalledWith("check_accessibility_permission");

    // Hide document -> 3s polling must pause
    setDocumentHidden(true);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    invokeMock.mockClear();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(invokeMock).not.toHaveBeenCalled();

    // Show document -> immediate re-check and resumes polling
    setDocumentHidden(false);
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await Promise.resolve();
    });
    expect(invokeMock).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3_000);
    });
    expect(invokeMock).toHaveBeenCalledTimes(2);

    unmount();
  });
});
