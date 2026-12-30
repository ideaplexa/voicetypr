import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { TranscriptionHistory } from "@/types";
import { RecentRecordings } from "../RecentRecordings";

const invokeMock = vi.fn();

vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true, isLinux: false }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@/contexts/ReadinessContext", () => ({
  useReadiness: () => ({}),
  useCanAutoInsert: () => true,
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ settings: null }),
}));

describe("History rows saved without an app path", () => {
  it("show the icon Insights has for that app", async () => {
    const icon = "data:image/png;base64,ZWRnZQ==";
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "get_usage_stats") {
        return { apps: [{ name: "Microsoft Edge", words: 4, icon_key: "edge-key" }] };
      }
      return cmd === "pill_app_icon" ? icon : null;
    });
    const item: TranscriptionHistory = {
      id: "old-edge",
      text: "Old Edge dictation",
      timestamp: new Date("2024-01-01T00:00:00Z"),
      model: "base.en",
      writing: { context_hint: { app_name: "msedge" } },
    };

    render(<RecentRecordings history={[item]} onHistoryUpdate={vi.fn()} />);

    const badge = await screen.findByLabelText("Application: Microsoft Edge");
    await waitFor(() => expect(badge.querySelector("img")).toHaveAttribute("src", icon));
  });
});
