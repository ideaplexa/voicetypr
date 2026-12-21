import { render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { WhisperSpeedCard } from "./WhisperSpeedCard";

const platform = vi.hoisted(() => ({ isMacOS: true, isWindows: false, isLinux: false }));

vi.mock("@/lib/platform", () => platform);

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: { whisper_speed_mode: false },
    updateSettings: vi.fn().mockResolvedValue(undefined),
  }),
}));

describe("WhisperSpeedCard", () => {
  beforeEach(() => {
    platform.isMacOS = true;
    platform.isWindows = false;
    platform.isLinux = false;
  });

  it("renders on macOS", () => {
    render(<WhisperSpeedCard />);

    expect(screen.getByText("Whisper performance")).toBeInTheDocument();
    expect(screen.getByText("Faster transcription")).toBeInTheDocument();
    expect(screen.getByText("Speeds up local transcription. Works best with Large v3 Turbo.")).toBeInTheDocument();
  });

  it("stays hidden on Windows", () => {
    platform.isMacOS = false;
    platform.isWindows = true;

    render(<WhisperSpeedCard />);

    expect(screen.queryByText("Whisper performance")).not.toBeInTheDocument();
    expect(screen.queryByText("Faster transcription")).not.toBeInTheDocument();
  });
});
