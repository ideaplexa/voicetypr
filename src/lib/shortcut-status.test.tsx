import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { NeedsYou } from "@/components/tabs/overview/NeedsAndTips";
import { ShortcutStatusNotice } from "@/components/sections/recording/ShortcutStatusNotice";
import { homeNeeds } from "@/lib/home-needs";
import { describeShortcutStatus, type ShortcutStatus } from "@/lib/shortcut-status";

vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true }));
const invoke = vi.fn<(command: string) => Promise<unknown>>();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (command: string) => invoke(command) }));
let emit: ((event: { payload: ShortcutStatus }) => void) | null = null;
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_event: string, handler: (event: { payload: ShortcutStatus }) => void) => {
    emit = handler;
    return Promise.resolve(() => undefined);
  },
}));

const fellBack: ShortcutStatus = {
  state: "unusable",
  key: "primary",
  reason: "unsupported_key",
  shortcut: "Alt+CapsLock",
  using: { hotkey: "Control+Space", binding: null, mode: "toggle" },
};
const reason = "Your shortcut Alt + CapsLock isn't supported in this version. Using Ctrl + Space for now.";

beforeEach(() => invoke.mockReset());

describe("describeShortcutStatus", () => {
  it("names the stored shortcut and what records in its place", () => {
    expect(describeShortcutStatus(fellBack)).toBe(reason);
  });
  it("says nothing once every stored shortcut records", () => {
    expect(describeShortcutStatus({ state: "usable" })).toBeNull();
    expect(describeShortcutStatus(null)).toBeNull();
  });
  it("tells a key this computer never sends from an unreadable row", () => {
    expect(describeShortcutStatus({ ...fellBack, key: "push_to_talk", reason: "never_fires", shortcut: "Shift+NumpadEnter" })).toMatch(/^Your push-to-talk shortcut .+ never reaches Voicetypr on this computer\. Using Ctrl \+ Space for now\.$/);
    expect(describeShortcutStatus({ ...fellBack, key: "unreadable", reason: "malformed", shortcut: null, using: null })).toBe("One of your saved shortcuts can't be read by this version.");
  });
});

it("shows the Home row with Choose a shortcut as its only action", async () => {
  const rows = homeNeeds({ kept: [], updateVersion: null, status: { label: "Ready", ready: true }, accessibilityMissing: false, shortcut: reason });
  const act = vi.fn();
  render(<NeedsYou rows={rows} onAct={act} />);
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
