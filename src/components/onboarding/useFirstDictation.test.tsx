import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const handlers = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (event: { payload: unknown }) => void) => {
    handlers.set(event, handler);
    return Promise.resolve(() => handlers.delete(event));
  }),
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

import { useFirstDictation } from "./useFirstDictation";

const cancels = () => mockInvoke.mock.calls.filter(([command]) => command === "cancel_onboarding_try");
const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape" }));

async function startTry() {
  const onResult = vi.fn();
  const hook = renderHook(() => useFirstDictation(true, false, onResult));
  await act(async () => {});
  await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));
  return { hook, onResult };
}

describe("useFirstDictation Esc Esc", () => {
  beforeEach(() => {
    handlers.clear();
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_onboarding_try") return { kind: "tries", left: 9 };
      if (command === "start_onboarding_try") return { id: "00000000000000aa", left: 8 };
      if (command === "stop_onboarding_try") return { heard: "hello there" };
      return undefined;
    });
  });

  it("returns the shortcut's native press identity when starting the try", async () => {
    renderHook(() => useFirstDictation(true, false, vi.fn()));
    await act(async () => {});
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: 17 }));
    expect(mockInvoke).toHaveBeenCalledWith("start_onboarding_try", { press: 17 });
  });

  it("throws the try away on a second Esc and shows no result", async () => {
    const { hook, onResult } = await startTry();
    expect(hook.result.current.listening).toBe(true);

    act(() => escape());
    expect(hook.result.current.listening).toBe(true);
    act(() => escape());

    expect(hook.result.current.listening).toBe(false);
    expect(mockInvoke).toHaveBeenCalledWith("cancel_onboarding_try", { id: "00000000000000aa" });
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));
    expect(onResult).not.toHaveBeenCalled();
  });

  it("cancels a try still starting once its start returns, never before", async () => {
    let started: (value: { id: string; left: number }) => void = () => {};
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_onboarding_try") return { kind: "tries", left: 9 };
      if (command === "start_onboarding_try") return new Promise((resolve) => (started = resolve));
      return undefined;
    });
    const hook = renderHook(() => useFirstDictation(true, false, vi.fn()));
    await act(async () => {});
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));

    act(() => {
      escape();
      escape();
    });
    expect(cancels()).toHaveLength(0);

    await act(async () => started({ id: "00000000000000aa", left: 8 }));
    expect(mockInvoke).toHaveBeenCalledWith("cancel_onboarding_try", { id: "00000000000000aa" });
    expect(hook.result.current.listening).toBe(false);
  });

  it("ignores Esc when no try is running", async () => {
    renderHook(() => useFirstDictation(true, false, vi.fn()));
    await act(async () => {});
    act(() => {
      escape();
      escape();
    });
    expect(cancels()).toHaveLength(0);
  });
});

describe("useFirstDictation keeps the reason a try gave no text", () => {
  beforeEach(() => {
    handlers.clear();
    mockInvoke.mockReset();
  });

  const respond = (stop: () => Promise<unknown>, start?: () => Promise<unknown>) =>
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_onboarding_try") return { kind: "tries", left: 9 };
      if (command === "start_onboarding_try") return start ? start() : { id: "00000000000000aa", left: 8 };
      if (command === "stop_onboarding_try") return stop();
      return undefined;
    });

  it("says no words were heard until the next try starts", async () => {
    respond(async () => ({ heard: "" }));
    const { hook, onResult } = await startTry();
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));

    expect(onResult).not.toHaveBeenCalled();
    expect(hook.result.current.problem).toMatch(/didn’t hear any words/);
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));
    expect(hook.result.current.problem).toBeNull();
  });

  it("shows the engine's error and the start error", async () => {
    respond(async () => Promise.reject("The engine is not ready. Try again."));
    const { hook } = await startTry();
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));
    expect(hook.result.current.problem).toBe("The engine is not ready. Try again.");

    respond(async () => ({ heard: "" }), async () => Promise.reject("Could not start the microphone"));
    await act(async () => handlers.get("onboarding-try-key")?.({ payload: true }));
    expect(hook.result.current.problem).toBe("Could not start the microphone");
  });

  it("explains a try that ended because the window lost focus", async () => {
    respond(async () => ({ heard: "hello there" }));
    const { hook } = await startTry();
    expect(hook.result.current.listening).toBe(true);

    act(() => window.dispatchEvent(new Event("blur")));
    expect(hook.result.current.listening).toBe(false);
    expect(hook.result.current.problem).toMatch(/lost focus/);
  });
});
