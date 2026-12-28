import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";

const platform = vi.hoisted(() => ({ isMacOS: false }));
vi.mock("@/lib/platform", () => ({
  get isMacOS() {
    return platform.isMacOS;
  },
  get isWindows() {
    return !platform.isMacOS;
  },
}));

const mockRecording = vi.hoisted(() => ({
  state: "idle" as string,
  error: null as string | null,
  isActive: false,
  startRecording: vi.fn(),
  stopRecording: vi.fn(),
  toggleRecording: vi.fn(),
}));
vi.mock("@/hooks/useRecording", () => ({
  useRecording: () => mockRecording,
}));

const mockSettings = vi.hoisted(
  () => ({ hotkey: "CommandOrControl+Space" }) as Record<string, unknown>,
);
vi.mock("@/contexts/SettingsContext", () => ({
  useSetting: (key: string) => mockSettings[key],
}));

const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const eventMock = vi.hoisted(() => ({
  shortcutSettingsChangedHandler: null as null | (() => void),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: () => void) => {
    if (event === "shortcut-settings-changed") {
      eventMock.shortcutSettingsChangedHandler = handler;
    }
    return Promise.resolve(() => {});
  }),
}));

import { useInAppRecordingHotkey } from "@/hooks/useInAppRecordingHotkey";
import { holdHotkeyCapture } from "@/lib/hotkey-capture";

function fireHotkey(target: Element, init: KeyboardEventInit = {}): void {
  target.dispatchEvent(
    new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
      code: "Space",
      key: " ",
      ...init,
    }),
  );
}

// A bare-modifier isolated-tap primary (e.g. Control alone), as returned by
// get_effective_primary_shortcut when no combo hotkey is configured.
const bareControlBinding = {
  id: "onboarding-primary-hold",
  action: "toggle_recording",
  shortcut: "",
  trigger: "pressed", // pass-through struct field; tapToggleModifier filters on trigger_kind/action only
  enabled: true,
  allow_risky_combo: false,
  trigger_kind: "isolated_tap",
  modifier: { modifier: "control", side: "either" },
};

const holdControlBinding = {
  ...bareControlBinding,
  action: "hold_to_record",
  trigger: "hold",
  trigger_kind: "modifier_hold",
};

// Dispatch a clean lone-modifier tap (keydown then keyup, same physical key).
function fireModifierTap(target: Element, init: KeyboardEventInit = {}): void {
  const opts = { bubbles: true, cancelable: true, code: "ControlLeft", key: "Control", ...init };
  target.dispatchEvent(new KeyboardEvent("keydown", opts));
  target.dispatchEvent(new KeyboardEvent("keyup", opts));
}

function fireModifierDown(target: Element, init: KeyboardEventInit = {}): void {
  target.dispatchEvent(
    new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      code: "ControlLeft",
      key: "Control",
      ...init,
    }),
  );
}

function fireModifierUp(target: Element, init: KeyboardEventInit = {}): void {
  target.dispatchEvent(
    new KeyboardEvent("keyup", {
      bubbles: true,
      cancelable: true,
      code: "ControlLeft",
      key: "Control",
      ...init,
    }),
  );
}

// Render the hook and flush the async get_effective_primary_shortcut load so the
// bare-modifier binding is in place before dispatching events.
async function renderWithBareModifier(): Promise<void> {
  renderHook(() => useInAppRecordingHotkey());
  await act(async () => {
    // Two microtask flushes: the invoke() promise resolves on the first, its
    // .then() (which sets the bare-modifier ref) on the second.
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function flushHoldStart(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => window.setTimeout(resolve, 0));
  });
}

describe("useInAppRecordingHotkey", () => {
  let editable: HTMLTextAreaElement;
  let nonEditable: HTMLDivElement;

  beforeEach(() => {
    platform.isMacOS = false;
    mockSettings.hotkey = "CommandOrControl+Space";
    mockRecording.isActive = false;
    mockRecording.state = "idle";
    mockRecording.startRecording.mockReset();
    mockRecording.stopRecording.mockReset();
    mockRecording.toggleRecording.mockReset();
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue({ binding: null, hotkey: null, mode: "toggle" });
    eventMock.shortcutSettingsChangedHandler = null;
    editable = document.createElement("textarea");
    nonEditable = document.createElement("div");
    document.body.append(editable, nonEditable);
  });

  afterEach(() => {
    editable.remove();
    nonEditable.remove();
  });

  it.each(["idle", "error", "starting", "recording", "stopping", "transcribing"])(
    "routes the hotkey to the backend toggle in %s state, never an explicit start or stop",
    (state) => {
      mockRecording.state = state;
      renderHook(() => useInAppRecordingHotkey());

      fireHotkey(editable);

      expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
      expect(mockRecording.startRecording).not.toHaveBeenCalled();
      expect(mockRecording.stopRecording).not.toHaveBeenCalled();
    },
  );

  it("stops an intercepted recording combo before bubble window listeners", () => {
    mockSettings.hotkey = "CommandOrControl+B";
    renderHook(() => useInAppRecordingHotkey());
    let sawCombo = false;
    const listener = (event: KeyboardEvent) => {
      if (event.key === "b" && event.ctrlKey) sawCombo = true;
    };
    window.addEventListener("keydown", listener);
    try {
      fireHotkey(editable, { code: "KeyB", key: "b" });
    } finally {
      window.removeEventListener("keydown", listener);
    }

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
    expect(sawCombo).toBe(false);
  });

  it("lets an unbound Ctrl+B reach bubble window listeners", () => {
    renderHook(() => useInAppRecordingHotkey());
    let sawCombo = false;
    const listener = (event: KeyboardEvent) => {
      if (event.key === "b" && event.ctrlKey) sawCombo = true;
    };
    window.addEventListener("keydown", listener);
    try {
      fireHotkey(editable, { code: "KeyB", key: "b" });
    } finally {
      window.removeEventListener("keydown", listener);
    }

    expect(sawCombo).toBe(true);
    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("sends a second press during a license wait to the toggle so the backend cancels the pending start", () => {
    // The first start is still validating: no Starting was published, so the
    // window still reports idle. An explicit start here would be dropped.
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable);
    fireHotkey(editable);

    expect(mockRecording.state).toBe("idle");
    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(2);
    expect(mockRecording.startRecording).not.toHaveBeenCalled();
  });

  it("on macOS ignores the hotkey when focus is not in an editable field", () => {
    platform.isMacOS = true;
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(nonEditable);

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
    expect(mockRecording.stopRecording).not.toHaveBeenCalled();
  });

  describe("while a hotkey field captures", () => {
    let release: () => void = () => {};
    afterEach(() => release());

    it("leaves the shortcut and Escape to the field", async () => {
      mockRecording.state = "recording";
      renderHook(() => useInAppRecordingHotkey());
      release = holdHotkeyCapture();

      fireHotkey(editable);
      nonEditable.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, code: "Escape", key: "Escape" }));

      expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
      expect(mockInvoke.mock.calls.filter(([command]) => command === "in_app_escape")).toHaveLength(0);

      release();
      fireHotkey(editable);
      expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
    });

    it("leaves a bare-modifier tap to the field", async () => {
      mockSettings.hotkey = "";
      mockInvoke.mockResolvedValue({ binding: bareControlBinding, hotkey: null, mode: "toggle" });
      await renderWithBareModifier();
      release = holdHotkeyCapture();

      fireModifierTap(editable);

      expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
    });
  });

  describe("Esc Esc cancel", () => {
    const fireEscape = (init: KeyboardEventInit = {}): KeyboardEvent => {
      const event = new KeyboardEvent("keydown", {
        bubbles: true,
        cancelable: true,
        code: "Escape",
        key: "Escape",
        ...init,
      });
      nonEditable.dispatchEvent(event);
      return event;
    };
    const escapeCalls = () => mockInvoke.mock.calls.filter(([command]) => command === "in_app_escape");

    it.each(["starting", "recording", "stopping", "transcribing"])(
      "on Windows reports each Esc to the backend during %s, without swallowing it",
      (state) => {
        mockRecording.state = state;
        renderHook(() => useInAppRecordingHotkey());

        const first = fireEscape();
        fireEscape();

        expect(escapeCalls()).toHaveLength(2);
        expect(first.defaultPrevented).toBe(false);
        expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
      },
    );

    it("ignores Esc while idle and a held Esc's auto-repeat", () => {
      renderHook(() => useInAppRecordingHotkey());
      fireEscape();
      mockRecording.state = "recording";
      fireEscape({ repeat: true });

      expect(escapeCalls()).toHaveLength(0);
    });

    it("leaves Esc to the native hook on macOS", () => {
      platform.isMacOS = true;
      mockRecording.state = "recording";
      renderHook(() => useInAppRecordingHotkey());
      fireEscape();

      expect(escapeCalls()).toHaveLength(0);
    });
  });

  it("on Windows toggles from anywhere in the window, where the low-level hook hears nothing", () => {
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(nonEditable);

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
    expect(mockRecording.startRecording).not.toHaveBeenCalled();
  });

  describe("combo release", () => {
    const releases = () => mockInvoke.mock.calls.filter(([command]) => command === "in_app_hotkey_released");
    const release = (target: Element) =>
      target.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, code: "Space", key: " " }));

    it("on Windows reports the release of a press it handled once, for hold to talk", async () => {
      renderHook(() => useInAppRecordingHotkey());

      fireHotkey(nonEditable);
      fireHotkey(nonEditable, { repeat: true });
      release(nonEditable);
      release(nonEditable);

      await vi.waitFor(() => expect(releases()).toHaveLength(1));
    });

    it("reports a quick release only after the press reached the backend", async () => {
      let pressed: (route: null) => void = () => {};
      mockRecording.toggleRecording.mockImplementationOnce(() => new Promise((resolve) => (pressed = resolve)));
      renderHook(() => useInAppRecordingHotkey());

      fireHotkey(nonEditable);
      release(nonEditable);
      await Promise.resolve();
      expect(releases()).toHaveLength(0);

      pressed(null);
      await vi.waitFor(() => expect(releases()).toHaveLength(1));
    });

    it("keeps a hold going when another key is let go", () => {
      renderHook(() => useInAppRecordingHotkey());

      fireHotkey(nonEditable);
      nonEditable.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, code: "KeyA", key: "a" }));
      expect(releases()).toHaveLength(0);
      nonEditable.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, code: "ControlLeft", key: "Control" }));

      return vi.waitFor(() => expect(releases()).toHaveLength(1));
    });

    it("reports Hybrid releases from macOS editable fields", async () => {
      platform.isMacOS = true;
      mockInvoke.mockResolvedValue({ binding: null, hotkey: "Control+Space", mode: "hybrid" });
      renderHook(() => useInAppRecordingHotkey());
      await flushHoldStart();
      fireHotkey(editable);
      release(editable);
      await vi.waitFor(() => expect(releases()).toHaveLength(1));
    });

    it("reports nothing for an unrelated key or a macOS toggle", () => {
      renderHook(() => useInAppRecordingHotkey());
      release(editable);
      expect(releases()).toHaveLength(0);

      platform.isMacOS = true;
      renderHook(() => useInAppRecordingHotkey());
      fireHotkey(editable);
      release(editable);
      expect(releases()).toHaveLength(0);
    });
  });

  it("on Windows matches the stored default primary Control+Space", () => {
    mockSettings.hotkey = "Control+Space";
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable);

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
  });

  it("matches the default the engine installs when the stored combo is malformed", async () => {
    mockSettings.hotkey = "Control+NotAKey";
    mockInvoke.mockImplementation((command: string) => Promise.resolve(command === "get_effective_primary_shortcut"
      ? { binding: null, hotkey: "Control+Space", mode: "toggle" }
      : null));
    await renderWithBareModifier();

    fireHotkey(editable);

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
  });

  it("ignores a combo that does not match the configured hotkey", () => {
    renderHook(() => useInAppRecordingHotkey());

    // Missing the Control modifier → plain Space.
    fireHotkey(editable, { ctrlKey: false });

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("sends a rapid second press to the backend, which owns the toggle window", () => {
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable);
    fireHotkey(editable);

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(2);
  });

  it("ignores auto-repeat keydowns", () => {
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable, { repeat: true });

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("ignores IME composition events", () => {
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable, { isComposing: true });

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("does nothing when no hotkey is configured", () => {
    mockSettings.hotkey = "";
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable);

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("leaves a bare-key hotkey to the field so typing still works", () => {
    mockSettings.hotkey = "Space";
    renderHook(() => useInAppRecordingHotkey());

    const event = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      code: "Space",
      key: " ",
    });
    const preventDefault = vi.spyOn(event, "preventDefault");
    editable.dispatchEvent(event);

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
    expect(preventDefault).not.toHaveBeenCalled();
  });

  it("ignores Shift-only combos that can produce typed characters", () => {
    mockSettings.hotkey = "Shift+Space";
    renderHook(() => useInAppRecordingHotkey());

    fireHotkey(editable, { ctrlKey: false, shiftKey: true });

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
  });

  it("ignores AltGr keystrokes so typing isn't stolen (Ctrl+Alt + AltGraph)", () => {
    mockSettings.hotkey = "CommandOrControl+Alt+Q";
    renderHook(() => useInAppRecordingHotkey());

    const event = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
      altKey: true,
      code: "KeyQ",
      key: "@",
    });
    // jsdom doesn't honor modifierAltGraph init reliably; force AltGraph on.
    Object.defineProperty(event, "getModifierState", {
      value: (key: string) => key === "AltGraph",
    });
    const preventDefault = vi.spyOn(event, "preventDefault");
    editable.dispatchEvent(event);

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
    expect(mockRecording.stopRecording).not.toHaveBeenCalled();
    expect(preventDefault).not.toHaveBeenCalled();
  });

  it.each([
    ["a lone-modifier tap", bareControlBinding],
    ["a lone-modifier hold", holdControlBinding],
  ])("on Windows leaves %s in a text field to the native hook, while a combo still toggles", async (_name, binding) => {
    mockSettings.hotkey = "";
    mockInvoke.mockResolvedValue({ binding, hotkey: null, mode: "toggle" });
    await renderWithBareModifier();

    fireModifierDown(editable);
    await flushHoldStart();
    fireModifierUp(editable);
    fireModifierTap(editable);

    expect(mockRecording.toggleRecording).not.toHaveBeenCalled();
    expect(mockRecording.startRecording).not.toHaveBeenCalled();
    expect(mockRecording.stopRecording).not.toHaveBeenCalled();

    mockSettings.hotkey = "CommandOrControl+Space";
    mockInvoke.mockResolvedValue({ binding: null, hotkey: "CommandOrControl+Space", mode: "toggle" });
    await act(async () => {
      eventMock.shortcutSettingsChangedHandler?.();
      await Promise.resolve();
      await Promise.resolve();
    });
    fireHotkey(editable);

    expect(mockRecording.toggleRecording).toHaveBeenCalledTimes(1);
  });
});
