import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecentRecordings } from "../RecentRecordings";
import { useHistoryDrafts } from "@/state/historyDrafts";
import type { TranscriptionHistory } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.mock("@/contexts/ReadinessContext", () => ({
  useCanAutoInsert: () => true,
  useReadiness: () => ({ canRecord: true, licenseValid: true, licenseStatus: "licensed", selectedModelAvailable: true, remoteSelected: false, remoteAvailable: null, hasMicrophonePermission: true }),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: { current_model: "small.en", current_model_engine: "whisper" } }),
}));

const entry = (id: string, text: string, time: string): TranscriptionHistory => ({
  id,
  text,
  timestamp: new Date(time),
  model: "base.en",
  status: "completed",
});
const older = entry("older", "Older transcript", "2026-09-29T10:00:00Z");
const newest = entry("newest", "Newest transcript", "2026-09-29T10:30:00Z");
const arrived = entry("arrived", "Just dictated", "2026-09-29T11:00:00Z");
const detail = () => screen.getByRole("region", { name: "Dictation detail" });

describe("History editing while dictations arrive", () => {
  // Unsaved drafts outlive a mount by design.
  beforeEach(() => useHistoryDrafts.getState().dropAll());

  it.each([
    ["an older entry", older],
    ["the newest entry", newest],
  ])("keeps an unsaved edit on %s", async (_case, edited) => {
    const user = userEvent.setup();
    const view = render(<RecentRecordings history={[newest, older]} />);
    await user.click(screen.getByRole("button", { name: new RegExp(edited.text) }));
    await user.click(screen.getByRole("button", { name: "Edit text" }));
    await user.type(screen.getByRole("textbox", { name: "Dictation text" }), " unsaved words");
    view.rerender(<RecentRecordings history={[arrived, newest, older]} />);
    expect(screen.getByRole("textbox", { name: "Dictation text" })).toHaveValue(`${edited.text} unsaved words`);
  });

  it("stays on an older entry that is only being read", async () => {
    const view = render(<RecentRecordings history={[newest, older]} />);
    await userEvent.click(screen.getByRole("button", { name: /Older transcript/ }));
    view.rerender(<RecentRecordings history={[arrived, newest, older]} />);
    expect(detail()).toHaveTextContent("Older transcript");
  });

  it("follows the newest again once an edit is cancelled", async () => {
    const user = userEvent.setup();
    const view = render(<RecentRecordings history={[newest, older]} />);
    await user.click(screen.getByRole("button", { name: "Edit text" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    view.rerender(<RecentRecordings history={[arrived, newest, older]} />);
    expect(detail()).toHaveTextContent("Just dictated");
  });
});
