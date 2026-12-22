import { render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecentRecordings } from "../RecentRecordings";
import type { TranscriptionHistory } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ ask: vi.fn(async () => true) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn() } }));
vi.mock("@/contexts/ReadinessContext", () => ({
  useCanRecord: () => true,
  useCanAutoInsert: () => true,
  useReadiness: () => ({
    canRecord: true,
    licenseValid: true,
    licenseStatus: "licensed",
    selectedModelAvailable: true,
    remoteSelected: false,
    remoteAvailable: null,
    hasMicrophonePermission: true,
  }),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: { current_model: "small.en", current_model_engine: "whisper" } }),
}));

const item = (id: string, text: string): TranscriptionHistory => ({
  id,
  text,
  timestamp: new Date("2026-06-16T10:00:00Z"),
  model: "base.en",
  status: "completed",
});

describe("History inspection handoff", () => {
  beforeEach(() => vi.clearAllMocks());

  it("opens the dictation handed over from Home after history finishes loading", () => {
    const rows = [item("first", "First transcript"), item("second", "Second transcript for inspection")];
    const view = render(
      <RecentRecordings history={[]} initialSelectedId="second" onHistoryUpdate={vi.fn()} />,
    );
    view.rerender(
      <RecentRecordings history={rows} initialSelectedId="second" onHistoryUpdate={vi.fn()} />,
    );
    const detail = screen.getByRole("region", { name: "Dictation detail" });
    expect(within(detail).getByText("Second transcript for inspection")).toBeInTheDocument();
    expect(within(detail).queryByText("First transcript")).not.toBeInTheDocument();
  });
});
