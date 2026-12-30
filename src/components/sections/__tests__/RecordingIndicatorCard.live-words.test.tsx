import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecordingIndicatorCard } from "../recording/RecordingIndicatorCard";
import type { AppSettings } from "@/types";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn<(cmd: string) => Promise<unknown>>(),
  emit: vi.fn(() => Promise.resolve()),
  updateSettings: vi.fn(() => Promise.resolve()),
  refreshSettings: vi.fn(() => Promise.resolve()),
}));

let mockSettings: AppSettings;
let streams = false;

vi.mock("@tauri-apps/api/core", () => ({ invoke: (cmd: string) => mocks.invoke(cmd) }));
vi.mock("@tauri-apps/api/event", () => ({
  emit: mocks.emit,
  listen: vi.fn().mockResolvedValue(() => undefined),
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mockSettings,
    updateSettings: mocks.updateSettings,
    refreshSettings: mocks.refreshSettings,
  }),
}));
vi.mock("@/components/sections/recording/IslandPreview", () => ({ IslandPreview: () => null }));

describe("RecordingIndicatorCard live words", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockSettings = {
      hotkey: "x",
      current_model: "parakeet-tdt-0.6b-v3",
      current_model_engine: "parakeet",
      speech_language: "en",
      theme: "system",
      pill_indicator_mode: "always",
      transcription_mode: "live_preview",
    };
    mocks.invoke.mockImplementation(async (cmd) =>
      cmd === "get_active_stream_capabilities"
        ? { capabilities: { supports_streaming: streams } }
        : null,
    );
  });

  it("is active and toggles when the model streams and Real-time words is on", async () => {
    streams = true;
    render(<RecordingIndicatorCard />);
    await userEvent.click(screen.getByRole("button", { name: "Pill settings" }));
    const toggle = screen.getByRole("switch", { name: "Show live words while you talk" });
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).toBeChecked();
    await userEvent.click(toggle);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ island_live_words: false });
  });

  it("is disabled with a link to Transcription when the model does not stream", async () => {
    streams = false;
    render(<RecordingIndicatorCard />);
    await userEvent.click(screen.getByRole("button", { name: "Pill settings" }));
    const toggle = screen.getByRole("switch", { name: "Show live words while you talk" });
    expect(toggle).toHaveAttribute("aria-disabled", "true");
    await userEvent.click(screen.getByRole("button", { name: "Turn on Real-time words in Transcription → Advanced" }));
    expect(mocks.emit).toHaveBeenCalledWith("navigate-to-section", "transcription");
  });

  it("is disabled when Real-time words is off", async () => {
    streams = true;
    mockSettings = { ...mockSettings, transcription_mode: "regular" };
    render(<RecordingIndicatorCard />);
    await userEvent.click(screen.getByRole("button", { name: "Pill settings" }));
    const toggle = screen.getByRole("switch", { name: "Show live words while you talk" });
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalled());
    expect(toggle).toHaveAttribute("aria-disabled", "true");
  });

  it("saves the edge offset once, when the slider is let go", async () => {
    render(<RecordingIndicatorCard />);
    await userEvent.click(screen.getByRole("button", { name: "Pill settings" }));
    // jsdom has no layout, so Base UI keeps the thumb hidden; check its label directly.
    const slider = screen.getByRole("slider", { hidden: true });
    expect(slider).toHaveAttribute("aria-labelledby", screen.getByText("Edge offset").id);
    const track = slider.closest("[data-slot=slider]") as HTMLElement;
    const control = track.querySelector("[data-slot=slider-track]")?.parentElement as HTMLElement;
    control.getBoundingClientRect = () => new DOMRect(0, 0, 100, 10);
    const at = (clientX: number) => ({ clientX, clientY: 5, button: 0, buttons: 1, pointerId: 1 });

    fireEvent.pointerDown(control, at(25));
    fireEvent.pointerMove(document, at(50));
    fireEvent.pointerMove(document, at(75));
    expect(screen.getByText("40px")).toBeInTheDocument();
    expect(mocks.updateSettings).not.toHaveBeenCalled();

    fireEvent.pointerUp(document, at(75));
    expect(mocks.updateSettings).toHaveBeenCalledExactlyOnceWith({ pill_indicator_offset: 40 });
  });
});
