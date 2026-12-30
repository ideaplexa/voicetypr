import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Event } from "@tauri-apps/api/event";
import { listen } from "@tauri-apps/api/event";
import { eventCoordinator } from "@/lib/EventCoordinator";
import { useEventCoordinator } from "@/hooks/useEventCoordinator";

const tauriListeners = new Map<string, Set<(event: Event<unknown>) => void>>();

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((eventName: string, cb: (event: Event<unknown>) => void) => {
    const set = tauriListeners.get(eventName) ?? new Set();
    set.add(cb);
    tauriListeners.set(eventName, set);
    return Promise.resolve(() => {
      set.delete(cb);
    });
  }),
}));

describe("EventCoordinator multiplexing and listener hygiene", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    tauriListeners.clear();
    eventCoordinator.clearWindowRegistrations("main");
    eventCoordinator.clearWindowRegistrations("pill");
    eventCoordinator.setActiveWindow("main");
  });

  afterEach(() => {
    eventCoordinator.clearWindowRegistrations("main");
    eventCoordinator.clearWindowRegistrations("pill");
  });

  it("multiplexes one Tauri listener across concurrent same-window handlers without clobbering", async () => {
    const firstHandler = vi.fn();
    const secondHandler = vi.fn();

    const unsub1 = await eventCoordinator.register("main", "history-updated", firstHandler);
    const unsub2 = await eventCoordinator.register("main", "history-updated", secondHandler);

    expect(vi.mocked(listen)).toHaveBeenCalledTimes(1);
    expect(tauriListeners.get("history-updated")?.size).toBe(1);

    for (const cb of tauriListeners.get("history-updated") ?? []) {
      cb({ payload: { id: 1 } } as Event<unknown>);
    }
    expect(firstHandler).toHaveBeenCalledWith({ id: 1 });
    expect(secondHandler).toHaveBeenCalledWith({ id: 1 });

    // Removing first handler keeps second active on the same multiplexed listener
    unsub1();
    expect(tauriListeners.get("history-updated")?.size).toBe(1);
    for (const cb of tauriListeners.get("history-updated") ?? []) {
      cb({ payload: { id: 2 } } as Event<unknown>);
    }
    expect(firstHandler).toHaveBeenCalledTimes(1);
    expect(secondHandler).toHaveBeenCalledTimes(2);

    // Removing final handler disposes the underlying Tauri listener
    unsub2();
    expect(tauriListeners.get("history-updated")?.size).toBe(0);
  });

  it("cleans up an in-flight useEventCoordinator registration if unmounted before listen resolves", async () => {
    let resolveListen!: (unlisten: () => void) => void;
    const rawUnlisten = vi.fn();
    vi.mocked(listen).mockImplementationOnce(
      () =>
        new Promise<() => void>((resolve) => {
          resolveListen = resolve;
        }),
    );

    const { result, unmount } = renderHook(() => useEventCoordinator("main"));
    let registerPromise!: Promise<() => void>;
    act(() => {
      registerPromise = result.current.registerEvent("late-event", vi.fn());
    });

    unmount();

    await act(async () => {
      resolveListen(rawUnlisten);
      await registerPromise;
    });

    expect(rawUnlisten).toHaveBeenCalledTimes(1);
  });
});
