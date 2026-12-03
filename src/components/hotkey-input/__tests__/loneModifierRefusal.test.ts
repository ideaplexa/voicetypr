import { describe, expect, it, vi } from "vitest";
import {
  cancelPendingRefusal,
  handleHotkeyKeyDown,
  handleHotkeyKeyUp,
  LONE_MODIFIER_REFUSAL_DELAY_MS,
  type HotkeyCaptureHandlerContext,
} from "../hotkeyCaptureHandlers";
import { ValidationPresets } from "@/lib/keyboard-normalizer";

function context(refuseBareModifier: boolean) {
  const keysRef = { current: new Set<string>() };
  const ctx: HotkeyCaptureHandlerContext = {
    keysRef,
    validationRulesRef: {
      current: ValidationPresets.custom({
        minKeys: 1,
        requireModifier: false,
        requireModifierForMultiKey: true,
        safeSingleKeyOnly: true,
      }),
    },
    handleCancelRef: { current: vi.fn() },
    onChangeRef: { current: vi.fn() },
    onBareModifierRef: { current: vi.fn() },
    allowBareModifier: false,
    refuseBareModifier,
    inline: false,
    setKeys: (keys) => {
      keysRef.current = keys;
    },
    setValidationError: vi.fn(),
    setPendingBareModifier: vi.fn(),
    setPendingHotkey: vi.fn(),
    setCurrentKeysDisplay: vi.fn(),
  };
  return ctx;
}

describe("lone modifier refusal", () => {
  it("says what to press instead when Ctrl is released on its own", () => {
    const ctx = context(true);
    handleHotkeyKeyDown(
      new KeyboardEvent("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true }),
      ctx,
    );
    expect(ctx.setValidationError).toHaveBeenLastCalledWith("");
    vi.useFakeTimers();
    try {
      handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: "Control", code: "ControlLeft" }), ctx);
      vi.advanceTimersByTime(LONE_MODIFIER_REFUSAL_DELAY_MS);
    } finally {
      vi.useRealTimers();
    }
    expect(ctx.setValidationError).toHaveBeenLastCalledWith(
      expect.stringMatching(
        /on its own doesn't work as a hotkey on Windows\. Add a key, like Ctrl \+ Shift \+ Space\./,
      ),
    );
    expect(ctx.setPendingHotkey).toHaveBeenLastCalledWith("");
  });

  it("still accepts Ctrl held with another key", () => {
    const ctx = context(true);
    handleHotkeyKeyDown(
      new KeyboardEvent("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true }),
      ctx,
    );
    handleHotkeyKeyDown(
      new KeyboardEvent("keydown", {
        key: "Shift",
        code: "ShiftLeft",
        ctrlKey: true,
        shiftKey: true,
      }),
      ctx,
    );
    handleHotkeyKeyDown(
      new KeyboardEvent("keydown", { key: " ", code: "Space", ctrlKey: true, shiftKey: true }),
      ctx,
    );
    handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: " ", code: "Space" }), ctx);
    expect(ctx.setPendingHotkey).toHaveBeenLastCalledWith(expect.stringMatching(/\+Shift\+Space$/));
    expect(ctx.setValidationError).toHaveBeenLastCalledWith("");
  });
  // The Windows hook took the press of Space; only its release arrives, in any
  // order relative to the modifiers.
  for (const releases of [
    [" ", "Shift", "Control"],
    [" ", "Control", "Shift"],
    ["Control", " ", "Shift"],
    ["Shift", "Control", " "],
    ["Control", "Shift", " "],
  ]) {
    it(`accepts Ctrl+Shift+Space whose Space press the system took, releasing ${releases.join(" then ")}`, () => {
      const ctx = context(true);
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true }),
        ctx,
      );
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", {
          key: "Shift",
          code: "ShiftLeft",
          ctrlKey: true,
          shiftKey: true,
        }),
        ctx,
      );
      const held = { ctrlKey: true, shiftKey: true };
      vi.useFakeTimers();
      try {
        for (const key of releases) {
          if (key === "Control") held.ctrlKey = false;
          if (key === "Shift") held.shiftKey = false;
          const code = key === " " ? "Space" : `${key}Left`;
          handleHotkeyKeyUp(new KeyboardEvent("keyup", { key, code, ...held }), ctx);
          vi.advanceTimersByTime(100);
        }
        vi.advanceTimersByTime(LONE_MODIFIER_REFUSAL_DELAY_MS);
      } finally {
        vi.useRealTimers();
      }
      expect(ctx.setValidationError).not.toHaveBeenCalledWith(expect.stringMatching(/on its own/));
      expect(ctx.setPendingHotkey).toHaveBeenLastCalledWith(
        expect.stringMatching(/\+Shift\+Space$/),
      );
    });
  }

  it("starts a new attempt when a key is pressed while a lone Ctrl waits to be refused", () => {
    const ctx = context(true);
    vi.useFakeTimers();
    try {
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true }),
        ctx,
      );
      handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: "Control", code: "ControlLeft" }), ctx);
      vi.advanceTimersByTime(100);
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", { key: "Alt", code: "AltLeft", altKey: true }),
        ctx,
      );
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", { key: "F8", code: "F8", altKey: true }),
        ctx,
      );
      handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: "F8", code: "F8", altKey: true }), ctx);
      vi.advanceTimersByTime(LONE_MODIFIER_REFUSAL_DELAY_MS);
    } finally {
      vi.useRealTimers();
    }
    expect(ctx.setPendingHotkey).toHaveBeenLastCalledWith("Alt+F8");
    expect(ctx.setValidationError).not.toHaveBeenCalledWith(expect.stringMatching(/on its own/));
  });

  it("drops a waiting refusal when capture stops", () => {
    const ctx = context(true);
    vi.useFakeTimers();
    try {
      handleHotkeyKeyDown(
        new KeyboardEvent("keydown", { key: "Control", code: "ControlLeft", ctrlKey: true }),
        ctx,
      );
      handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: "Control", code: "ControlLeft" }), ctx);
      cancelPendingRefusal(ctx);
      vi.advanceTimersByTime(LONE_MODIFIER_REFUSAL_DELAY_MS);
    } finally {
      vi.useRealTimers();
    }
    expect(ctx.setValidationError).not.toHaveBeenCalledWith(expect.stringMatching(/on its own/));
  });
});
