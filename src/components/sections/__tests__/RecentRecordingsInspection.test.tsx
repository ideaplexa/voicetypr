import { render, screen, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import userEvent from "@testing-library/user-event";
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

const invokeMock = vi.mocked(invoke);

const item = (id: string, text: string): TranscriptionHistory => ({
  id,
  text,
  timestamp: new Date("2026-06-16T10:00:00Z"),
  model: "base.en",
  recording_file: `${id}.wav`,
  status: "completed",
});

describe("History inspection handoff", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    invokeMock.mockImplementation(async (cmd) => (cmd === "check_recording_exists" ? true : null));
  });

  it("opens a deep dictation handed over from Home after history finishes loading", async () => {
    const rows = [
      item("first", "First transcript"),
      ...Array.from({ length: 498 }, (_, index) =>
        item(`filler-${index}`, `Filler transcript ${index}`),
      ),
      item("second", "Second transcript for inspection"),
    ];
    const view = render(
      <RecentRecordings history={[]} initialSelectedId="second" onHistoryUpdate={vi.fn()} />,
    );
    view.rerender(
      <RecentRecordings history={rows} initialSelectedId="second" onHistoryUpdate={vi.fn()} />,
    );
    const detail = screen.getByRole("region", { name: "Dictation detail" });
    expect(within(detail).getByText("Second transcript for inspection")).toBeInTheDocument();
    expect(within(detail).queryByText("First transcript")).not.toBeInTheDocument();
    await screen.findByTitle("Re-transcribe with current source");
    expect(invokeMock.mock.calls.filter(([cmd]) => cmd === "check_recording_exists")).toEqual([
      ["check_recording_exists", { filename: "second.wav" }],
    ]);
  });

  it("shows the drawer's retry action while another row's check is still pending", async () => {
    const originalWidth = window.innerWidth;
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 500 });
    try {
      invokeMock.mockImplementation((cmd, args) => {
        if (cmd !== "check_recording_exists") return Promise.resolve(null);
        const { filename } = args as { filename: string };
        return filename === "first.wav" ? new Promise(() => {}) : Promise.resolve(true);
      });
      render(<RecentRecordings history={[item("first", "First"), item("second", "Second")]} />);
      await userEvent.click(screen.getByRole("button", { name: /Second/ }));
      const drawer = await screen.findByRole("dialog", { name: "Dictation detail" });
      expect(
        await within(drawer).findByTitle("Re-transcribe with current source"),
      ).toBeInTheDocument();
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
    }
  });
});
