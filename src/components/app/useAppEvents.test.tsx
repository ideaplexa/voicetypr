import { StrictMode } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";
import type { Event } from "@tauri-apps/api/event";
import { listen } from "@tauri-apps/api/event";
import { eventCoordinator } from "@/lib/EventCoordinator";
import { toast } from "sonner";
import { useAppEvents } from "./useAppEvents";
import { clearLicenseReason, useLicenseReason } from "@/lib/license-reason";

const listeners = new Map<string, Set<(event: Event<unknown>) => void>>();
const pendingOverview: Array<() => void> = [];

vi.mock("@/components/polish/usePolishErrorEvents", () => ({ usePolishErrorEvents: () => {} }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn(), warning: vi.fn(), dismiss: vi.fn() }) }));

function deferredOverviewListen(eventName: string, handler: (event: Event<unknown>) => void) {
  const active = listeners.get(eventName) ?? new Set<(event: Event<unknown>) => void>();
  listeners.set(eventName, active);
  const attach = () => {
    active.add(handler);
    return () => {
      active.delete(handler);
    };
  };
  if (eventName !== "navigate-to-overview") return Promise.resolve(attach());
  return new Promise<() => void>((resolve) => {
    pendingOverview.push(() => resolve(attach()));
  });
}

describe("useAppEvents registration lifecycle", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    listeners.clear();
    pendingOverview.length = 0;
    eventCoordinator.clearWindowRegistrations("main");
    eventCoordinator.setActiveWindow("main");
    vi.mocked(listen).mockImplementation((eventName, handler) =>
      deferredOverviewListen(eventName, handler as (event: Event<unknown>) => void),
    );
  });

  afterEach(() => eventCoordinator.clearWindowRegistrations("main"));

  it("keeps the replacement StrictMode listener when registrations resolve out of order", async () => {
    const setActiveSection = vi.fn();
    const options = {
      setActiveSection,
      setSourceFilter: vi.fn(),
    };
    const mounted = renderHook(() => useAppEvents(options), { wrapper: StrictMode });
    // EventCoordinator multiplexes concurrent registrations for the same event
    // onto a single Tauri listen() call.
    expect(pendingOverview).toHaveLength(1);

    await act(async () => pendingOverview[0]());
    await waitFor(() => expect(listeners.get("hotkey-registration-failed")?.size).toBe(1));
    await act(async () => {});

    expect(listeners.get("hotkey-registration-failed")?.size).toBe(1);
    expect(listeners.get("navigate-to-overview")?.size).toBe(1);
    act(() => {
      for (const handler of listeners.get("navigate-to-overview") ?? []) {
        handler({ payload: null } as Event<unknown>);
      }
    });
    expect(setActiveSection).toHaveBeenCalledTimes(1);
    expect(setActiveSection).toHaveBeenCalledWith("history");
    mounted.unmount();
    expect(listeners.get("hotkey-registration-failed")?.size).toBe(0);
    expect(listeners.get("navigate-to-overview")?.size).toBe(0);
  });

  it("routes tray and island events to main while the island is active", async () => {
    const options = {
      setActiveSection: vi.fn(),
      setSourceFilter: vi.fn(),
      openSettingsPane: vi.fn(),
    };
    const mounted = renderHook(() => useAppEvents(options));
    await act(async () => pendingOverview[0]());
    await waitFor(() => expect(listeners.get("island-navigate")?.size).toBe(1));
    eventCoordinator.setActiveWindow("pill");
    act(() => {
      for (const handler of listeners.get("main-navigate") ?? [])
        handler({ payload: { screen: "settings", pane: "shortcuts" } } as Event<unknown>);
      for (const handler of listeners.get("island-navigate") ?? [])
        handler({ payload: "open_cloud_keys" } as Event<unknown>);
    });
    expect(options.openSettingsPane).toHaveBeenCalledWith("shortcuts");
    expect(options.setSourceFilter).toHaveBeenCalledWith("cloud");
    expect(options.setActiveSection).toHaveBeenCalledWith("transcription");
    mounted.unmount();
  });

  it("routes backend Settings pane events and accepts only known section ids", async () => {
    const setActiveSection = vi.fn();
    renderHook(() =>
      useAppEvents({
        setActiveSection,
        setSourceFilter: vi.fn(),
      }),
    );
    await act(async () => pendingOverview[0]());
    await waitFor(() => expect(listeners.get("navigate-to-section")?.size).toBe(1));
    for (const pane of [
      "general",
      "shortcuts",
      "storage",
      "network",
      "agent",
      "advanced",
      "license",
    ]) {
      act(() => {
        for (const handler of listeners.get("navigate-to-settings") ?? [])
          handler({ payload: pane } as Event<unknown>);
      });
      expect(setActiveSection).toHaveBeenLastCalledWith(pane);
    }
    act(() => {
      for (const handler of listeners.get("navigate-to-settings") ?? [])
        handler({ payload: undefined } as Event<unknown>);
    });
    expect(setActiveSection).toHaveBeenLastCalledWith("settings");
    act(() => {
      for (const handler of listeners.get("navigate-to-section") ?? [])
        handler({ payload: "network" } as Event<unknown>);
    });
    expect(setActiveSection).toHaveBeenLastCalledWith("network");
    setActiveSection.mockClear();
    act(() => {
      for (const handler of listeners.get("navigate-to-section") ?? [])
        handler({ payload: "unknown" } as Event<unknown>);
    });
    expect(setActiveSection).not.toHaveBeenCalled();
  });

  it.each(["main-navigate", "navigate-to-section", "navigate-to-settings"] as const)(
    "%s opens every Settings pane without replacing the page",
    async (eventName) => {
      const options = {
        setActiveSection: vi.fn(),
        setSourceFilter: vi.fn(),
        openSettingsPane: vi.fn(),
      };
      const mounted = renderHook(() => useAppEvents(options));
      await act(async () => pendingOverview[0]());
      await waitFor(() => expect(listeners.get("navigate-to-section")?.size).toBe(1));
      for (const pane of [
        "general",
        "shortcuts",
        "storage",
        "network",
        "agent",
        "advanced",
        "license",
      ]) {
        act(() => {
          for (const handler of listeners.get(eventName) ?? [])
            handler({
              payload: eventName === "main-navigate" ? { screen: "settings", pane } : pane,
            } as Event<unknown>);
        });
        expect(options.openSettingsPane).toHaveBeenLastCalledWith(pane);
      }
      expect(options.setActiveSection).not.toHaveBeenCalled();
      mounted.unmount();
    },
  );

  it.each(["main-navigate", "navigate-to-section"] as const)(
    "%s opens all page destinations including Insights",
    async (eventName) => {
      const options = {
        setActiveSection: vi.fn(),
        setSourceFilter: vi.fn(),
        openSettingsPane: vi.fn(),
      };
      const mounted = renderHook(() => useAppEvents(options));
      await act(async () => pendingOverview[0]());
      await waitFor(() => expect(listeners.get("navigate-to-section")?.size).toBe(1));
      for (const screen of [
        "home",
        "history",
        "insights",
        "models",
        "transcription",
        "polish",
        "recording",
        "dictionary",
        "help",
      ]) {
        act(() => {
          for (const handler of listeners.get(eventName) ?? [])
            handler({
              payload: eventName === "main-navigate" ? { screen } : screen,
            } as Event<unknown>);
        });
        expect(options.setActiveSection).toHaveBeenLastCalledWith(screen);
      }
      expect(options.openSettingsPane).not.toHaveBeenCalled();
      mounted.unmount();
    },
  );

  it("an older cleanup cannot remove a replacement registration", async () => {
    const first = await eventCoordinator.register("main", "test-cleanup", vi.fn());
    const secondHandler = vi.fn();
    const second = await eventCoordinator.register("main", "test-cleanup", secondHandler);
    first();
    expect(listeners.get("test-cleanup")?.size).toBe(1);
    act(() => {
      for (const handler of listeners.get("test-cleanup") ?? []) {
        handler({ payload: null } as Event<unknown>);
      }
    });
    expect(secondHandler).toHaveBeenCalledOnce();
    second();
  });

  describe("a shortcut press that can't dictate yet", () => {
    const fire = (eventName: string, payload: unknown) =>
      act(() => {
        for (const handler of listeners.get(eventName) ?? []) handler({ payload } as Event<unknown>);
      });
    const mount = (setupOpen = false, pillShown = true) => {
      const options = {
        setActiveSection: vi.fn(),
        setSourceFilter: vi.fn(),
        setupOpen,
        pillShown,
      };
      renderHook(() => useAppEvents(options));
      return options;
    };
    afterEach(() => localStorage.clear());

    it("answers before any trial on the License page it opens, with the reason said once and no toast", async () => {
      const options = mount();
      const reason = renderHook(() => useLicenseReason());
      await act(async () => pendingOverview.forEach((resolve) => resolve()));
      await waitFor(() => expect(listeners.get("license-required")?.size).toBe(1));
      fire("license-required", { title: "Start your free trial", message: "Start your free trial here to dictate.", kind: "trial_not_started" });
      await waitFor(() => expect(reason.result.current).toBe("shortcut-before-trial"));
      expect(options.setActiveSection).toHaveBeenCalledWith("license");
      expect(toast).not.toHaveBeenCalled();
      expect(toast.error).not.toHaveBeenCalled();
      act(() => clearLicenseReason());
      reason.unmount();
    });

    it("leaves a press before any trial to the pill while setup is open, with no toast and no page behind setup", async () => {
      const options = mount(true);
      const reason = renderHook(() => useLicenseReason());
      await act(async () => pendingOverview.forEach((resolve) => resolve()));
      await waitFor(() => expect(listeners.get("license-required")?.size).toBe(1));
      fire("license-required", { title: "Start your free trial", message: "Start your free trial here to dictate.", kind: "trial_not_started" });
      expect(toast).not.toHaveBeenCalled();
      expect(toast.error).not.toHaveBeenCalled();
      expect(options.setActiveSection).not.toHaveBeenCalled();
      expect(reason.result.current).toBeNull();
      reason.unmount();
    });

    it("says it once inside setup when the pill is off, so the press is never silent", async () => {
      const options = mount(true, false);
      await act(async () => pendingOverview.forEach((resolve) => resolve()));
      await waitFor(() => expect(listeners.get("license-required")?.size).toBe(1));
      fire("license-required", { title: "Start your free trial", message: "Start your free trial here to dictate.", kind: "trial_not_started" });
      fire("license-required", { title: "Start your free trial", message: "Start your free trial here to dictate.", kind: "trial_not_started" });
      expect(toast).toHaveBeenCalledTimes(2);
      const [title, shown] = vi.mocked(toast).mock.calls[0] as unknown as [string, { id: string; duration: number }];
      expect(title).toBe("Dictation starts with a 7-day trial");
      expect(shown).toMatchObject({ id: "trial-not-started", duration: Infinity });
      expect(vi.mocked(toast).mock.calls[1][1]).toMatchObject({ id: "trial-not-started" });
      expect(options.setActiveSection).not.toHaveBeenCalled();
    });

    it("ends the pill-off trial line only once setup closes, access is granted or the pill is back", () => {
      const options = { setActiveSection: vi.fn(), setSourceFilter: vi.fn(), setupOpen: true, pillShown: false, hasAccess: false };
      const mounted = renderHook((props: typeof options) => useAppEvents(props), { initialProps: options });
      expect(toast.dismiss).not.toHaveBeenCalled();
      mounted.rerender({ ...options });
      expect(toast.dismiss).not.toHaveBeenCalled();
      for (const change of [{ hasAccess: true }, { setupOpen: false }, { pillShown: true }]) {
        vi.mocked(toast.dismiss).mockClear();
        mounted.rerender({ ...options, ...change });
        expect(toast.dismiss).toHaveBeenCalledWith("trial-not-started");
        mounted.rerender(options);
      }
    });

    it("opens History for a missing engine instead of forcing setup back", async () => {
      localStorage.setItem("setup_resume_step", "source");
      localStorage.setItem("setup_left_for_later", "1");
      const options = mount();
      await act(async () => pendingOverview.forEach((resolve) => resolve()));
      await waitFor(() => expect(listeners.get("no-models-error")?.size).toBe(1));
      fire("no-models-error", { message: "No models" });
      await waitFor(() => expect(options.setActiveSection).toHaveBeenCalledWith("history"));
    });
  });
});
