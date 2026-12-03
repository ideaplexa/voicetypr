import { describe, expect, it, vi } from "vitest";
import {
  handleHotkeyKeyDown,
  handleHotkeyKeyUp,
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
    handleHotkeyKeyUp(new KeyboardEvent("keyup", { key: "Control", code: "ControlLeft" }), ctx);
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
  for (const order of [
    ["Shift", "Control"],
    ["Control", "Shift"],
  ]) {
    it(`accepts a shortcut whose key press the system took, releasing ${order.join(" then ")}`, () => {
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
      handleHotkeyKeyUp(
        new KeyboardEvent("keyup", { key: " ", code: "Space", ctrlKey: true, shiftKey: true }),
        ctx,
      );
      for (const key of order) {
        handleHotkeyKeyUp(new KeyboardEvent("keyup", { key, code: `${key}Left` }), ctx);
      }
      expect(ctx.setValidationError).not.toHaveBeenCalledWith(expect.stringMatching(/on its own/));
      expect(ctx.setPendingHotkey).toHaveBeenLastCalledWith(
        expect.stringMatching(/\+Shift\+Space$/),
      );
    });
  }
});
