import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NeedsStrip } from "@/components/history/NeedsStrip";
import { ShortcutStatusNotice } from "@/components/sections/recording/ShortcutStatusNotice";
import { homeNeeds } from "@/lib/home-needs";
import { shortcutNotice, type ShortcutStatus } from "@/lib/shortcut-status";

vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true }));
const invoke = vi.fn<(command: string) => Promise<unknown>>();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (command: string) => invoke(command) }));
let emit: ((event: { payload: ShortcutStatus }) => void) | null = null;
let registered: Promise<void> = Promise.resolve();
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_event: string, handler: (event: { payload: ShortcutStatus }) => void) => {
    emit = handler;
    return registered.then(() => () => undefined);
  },
}));

const fellBack: ShortcutStatus = {
  state: "unusable",
  key: "primary",
  reason: "unsupported_key",
  shortcut: "Alt+CapsLock",
  using: { hotkey: "Control+Space", binding: null, mode: "toggle" },
  lost_rows: 0,
  unreadable_rows: 0,
};
const reason = "Your shortcut Alt + CapsLock isn't supported in this version. Using Ctrl + Space for now.";

beforeEach(() => invoke.mockReset());

describe("shortcutNotice", () => {
  it("names the stored shortcut and what records in its place", () => {
    expect(shortcutNotice(fellBack)).toEqual({ reason });
  });
  it("says nothing once every stored shortcut records", () => {
    expect(shortcutNotice({ state: "usable" })).toBeNull();
    expect(shortcutNotice(null)).toBeNull();
  });
  it("names how a lone-modifier or hold fallback records", () => {
    const binding = { id: "onboarding-primary-hold", action: "hold_to_record", shortcut: "", trigger: "hold", enabled: true, allow_risky_combo: false, trigger_kind: "modifier_hold", modifier: { modifier: "alt", side: "right" } } as const;
    expect(shortcutNotice({ ...fellBack, using: { hotkey: null, binding, mode: "hold" } })?.reason).toMatch(/ Hold Right Alt to record for now\.$/);
    expect(shortcutNotice({ ...fellBack, using: { hotkey: null, binding: { ...binding, trigger_kind: "isolated_tap" }, mode: "toggle" } })?.reason).toMatch(/ Tap Right Alt to record for now\.$/);
    expect(shortcutNotice({ ...fellBack, key: "push_to_talk", reason: "never_fires", shortcut: "Shift+NumpadEnter", using: { hotkey: "Control+Space", binding: null, mode: "hold" } })).toEqual({
      reason: expect.stringMatching(/^Your push-to-talk shortcut .+ never reaches Voicetypr on this computer\. Hold Ctrl \+ Space to record for now\.$/),
    });
  });
  it("says everything choosing a shortcut turns off or removes", () => {
    expect(shortcutNotice({ ...fellBack, key: "shortcut", shortcut: "Shift+F21", reason: "never_fires", using: null, lost_rows: 1 })?.reason).toBe(
      "Your shortcut Shift + F21 never reaches Voicetypr on this computer. Choosing a shortcut turns it off.",
    );
    expect(shortcutNotice({ ...fellBack, key: "unreadable", reason: "malformed", shortcut: null, using: null, unreadable_rows: 1 })?.reason).toBe(
      "One of your saved shortcuts can't be read by this version. Choosing a shortcut removes it.",
    );
    expect(shortcutNotice({ ...fellBack, lost_rows: 2, unreadable_rows: 1 })?.reason).toBe(
      `${reason} Choosing a shortcut turns off 2 saved shortcuts that can't record and removes 1 saved shortcut this version can't read.`,
    );
    expect(shortcutNotice({ ...fellBack, key: "unreadable", reason: "malformed", shortcut: null, using: null, unreadable_rows: 3 })?.reason).toBe(
      "3 of your saved shortcuts can't be read by this version. Choosing a shortcut removes them.",
    );
  });
});

it("shows the Needs-you row with Choose a shortcut as its only action", async () => {
  const rows = homeNeeds({ kept: [], updateVersion: null, status: { label: "Ready", ready: true }, accessibilityMissing: false, shortcut: { reason } });
  const act = vi.fn();
  render(<NeedsStrip rows={rows} onAct={act} />);
  expect(screen.getByText(reason)).toBeInTheDocument();
  expect(screen.getAllByRole("button")).toHaveLength(1);
  await userEvent.setup().click(screen.getByRole("button", { name: /^Choose a shortcut:/ }));
  expect(act.mock.lastCall?.[0].action).toEqual({ kind: "screen", screen: "recording" });
  expect(screen.queryByRole("link")).not.toBeInTheDocument();
});

it("shows the Recording banner with one action until a usable shortcut is saved", async () => {
  invoke.mockResolvedValue(fellBack);
  const choose = vi.fn();
  render(<ShortcutStatusNotice onChoose={choose} />);
  expect(await screen.findByRole("alert")).toHaveTextContent(reason);
  expect(screen.getAllByRole("button")).toHaveLength(1);
  expect(screen.queryByRole("link")).not.toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole("button", { name: "Choose a shortcut" }));
  expect(choose).toHaveBeenCalledOnce();

  act(() => emit?.({ payload: { state: "usable" } }));
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

it("reads the status only once it listens, so a change during registration is kept", async () => {
  let register = () => {};
  registered = new Promise((resolve) => (register = resolve));
  invoke.mockResolvedValue(fellBack);
  render(<ShortcutStatusNotice onChoose={vi.fn()} />);
  await Promise.resolve();
  expect(invoke).not.toHaveBeenCalled();
  await act(async () => register());
  expect(await screen.findByRole("alert")).toBeInTheDocument();
  expect(invoke).toHaveBeenCalledWith("get_shortcut_status");
  registered = Promise.resolve();
});
