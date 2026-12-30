import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { toast } from "sonner";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useHistoryDrafts } from "@/state/historyDrafts";
import type { TranscriptionHistory } from "@/types";
import { RecentRecordings } from "../RecentRecordings";

const effective = vi.hoisted(() => ({ mode: "toggle" }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (command: string) =>
    command === "get_effective_primary_shortcut"
      ? { binding: null, hotkey: "Alt+Space", mode: effective.mode }
      : undefined,
  ),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true) }));
vi.mock("@/contexts/ReadinessContext", () => ({
  useReadiness: () => ({ canRecord: true, licenseValid: true, licenseStatus: "licensed", selectedModelAvailable: true, remoteSelected: false, remoteAvailable: null, hasMicrophonePermission: true }),
  useCanAutoInsert: () => true,
}));
const settings = { current_model: "small.en", current_model_engine: "whisper" };
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings }) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));

const entry = (id: string, text: string): TranscriptionHistory => ({ id, text, timestamp: new Date(id), model: "base.en" });
const older = entry("2024-01-01T00:00:00Z", "Older words");
const newer = entry("2024-01-02T00:00:00Z", "Newer words");
const arriving = entry("2024-01-03T00:00:00Z", "Arriving words");

const editor = () => screen.getByRole("textbox", { name: "Dictation text" });
const pick = (id: string) => fireEvent.click(document.getElementById(`history-item-${id}`) as HTMLElement);

beforeEach(() => {
  useHistoryDrafts.getState().dropAll();
  effective.mode = "toggle";
  vi.clearAllMocks();
  Object.defineProperty(window, "innerWidth", { value: 1200, configurable: true });
});

describe("unsaved History edits", () => {
  it("keeps the edit open when a new dictation arrives", () => {
    const { rerender } = render(<RecentRecordings history={[newer, older]} />);
    fireEvent.click(screen.getByRole("button", { name: "Edit text" }));
    fireEvent.change(editor(), { target: { value: "Half-finished edit" } });

    rerender(<RecentRecordings history={[arriving, newer, older]} />);

    expect(editor()).toHaveValue("Half-finished edit");
  });

  it("keeps each entry's edit across selecting another entry and leaving History", () => {
    const { unmount } = render(<RecentRecordings history={[newer, older]} />);
    fireEvent.click(screen.getByRole("button", { name: "Edit text" }));
    fireEvent.change(editor(), { target: { value: "Edit of the newer one" } });

    pick(older.id);
    expect(screen.queryByRole("textbox", { name: "Dictation text" })).not.toBeInTheDocument();
    unmount();

    render(<RecentRecordings history={[newer, older]} />);
    expect(editor()).toHaveValue("Edit of the newer one");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(useHistoryDrafts.getState().drafts).toEqual({});
  });

  it("still opens a new dictation when nothing is being edited", () => {
    const { rerender } = render(<RecentRecordings history={[newer, older]} />);
    rerender(<RecentRecordings history={[arriving, newer, older]} />);
    expect(document.getElementById(`history-item-${arriving.id}`)).toHaveAttribute("aria-current", "true");
  });
});

it("reports a failed copy instead of claiming it worked", async () => {
  Object.defineProperty(navigator, "clipboard", { value: { writeText: vi.fn().mockRejectedValue(new Error("denied")) }, configurable: true });
  render(<RecentRecordings history={[newer]} />);
  fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  await waitFor(() => expect(toast.error).toHaveBeenCalled());
  expect(toast.success).not.toHaveBeenCalled();
});

it("words the empty hint for the recording mode in use", async () => {
  effective.mode = "hold";
  render(<RecentRecordings history={[]} hotkey="Alt+Space" />);
  expect(await screen.findByText(/while you speak/)).toHaveTextContent(/Hold/);
});
