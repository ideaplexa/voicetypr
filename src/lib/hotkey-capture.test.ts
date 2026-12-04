import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "@testing-library/react";

const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

import { useHotkeyCapture } from "@/components/hotkey-input/useHotkeyCapture";
import { holdHotkeyCapture, hotkeyCaptureActive } from "@/lib/hotkey-capture";

const published = () =>
  mockInvoke.mock.calls
    .filter(([command]) => command === "set_hotkey_capture")
    .map(([, args]) => (args as { active: boolean }).active);

describe("hotkey capture flag", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(undefined);
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
  });
  afterEach(() => vi.restoreAllMocks());

  it("is set while a field captures and cleared when the last one lets go", () => {
    const first = holdHotkeyCapture();
    const second = holdHotkeyCapture();
    expect(hotkeyCaptureActive()).toBe(true);
    first();
    first();
    expect(hotkeyCaptureActive()).toBe(true);
    second();
    expect(hotkeyCaptureActive()).toBe(false);
    expect(published()).toEqual([true, false]);
  });

  it("is cleared when the window loses focus and restored when it comes back", () => {
    const release = holdHotkeyCapture();
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    release();
    window.dispatchEvent(new Event("focus"));
    expect(published()).toEqual([true, false, true, false]);
  });

  it("is renewed while the field captures and stops renewing once released", () => {
    vi.useFakeTimers();
    try {
      const release = holdHotkeyCapture();
      vi.advanceTimersByTime(60_000);
      vi.advanceTimersByTime(60_000);
      expect(published()).toEqual([true, true, true]);
      release();
      vi.advanceTimersByTime(180_000);
      expect(published()).toEqual([true, true, true, false]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops renewing while the window is in the background", () => {
    vi.useFakeTimers();
    try {
      const release = holdHotkeyCapture();
      window.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(180_000);
      expect(published()).toEqual([true, false]);
      release();
    } finally {
      vi.useRealTimers();
    }
  });

  it("is cleared when a capturing field unmounts", () => {
    const { unmount } = renderHook(() => useHotkeyCapture({ value: "", onChange: () => {}, inline: true }));
    expect(hotkeyCaptureActive()).toBe(true);
    unmount();
    expect(hotkeyCaptureActive()).toBe(false);
    expect(published()).toEqual([true, false]);
  });
});
