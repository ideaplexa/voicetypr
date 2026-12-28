import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AdvancedSection } from "../AdvancedSection";

const platformMock = vi.hoisted(() => ({ isMacOS: false }));
const invokeMock = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));

vi.mock("@/lib/platform", () => platformMock);

vi.mock("@/contexts/ReadinessContext", () => ({
  useReadiness: () => ({
    hasAccessibilityPermission: true,
    hasMicrophonePermission: true,
    isLoading: false,
    requestAccessibilityPermission: vi.fn(),
    requestMicrophonePermission: vi.fn(),
    checkAccessibilityPermission: vi.fn(),
    checkMicrophonePermission: vi.fn(),
  }),
}));

vi.mock("@/components/sections/ResetSection", () => ({
  ResetSection: () => <h2>Reset app / start over</h2>,
}));

describe("AdvancedSection", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    platformMock.isMacOS = false;
  });

  it("owns quick fixes and reset controls on Troubleshooting", () => {
    render(<AdvancedSection />);

    expect(screen.getByRole("heading", { name: /Troubleshooting/ })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Quick fixes" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Reset app / start over" })).toBeInTheDocument();
    expect(
      screen.getByText("Common issues you can check yourself before reporting."),
    ).toBeInTheDocument();
    for (const title of [
      "Recording not working",
      "Shortcut not responding",
      "Text not inserting",
      "Model download stuck",
    ]) {
      expect(screen.getByText(title)).toBeInTheDocument();
    }
    expect(
      screen.queryByRole("heading", { name: "Privacy & diagnostics" }),
    ).not.toBeInTheDocument();
  });

  it("sends each Windows quick fix to the screen that fixes it", async () => {
    const user = userEvent.setup();
    const onNavigate = vi.fn();
    render(<AdvancedSection onNavigate={onNavigate} />);

    expect(
      screen.getByText("Click into a text field and check that Paste automatically is on."),
    ).toBeInTheDocument();
    for (const button of screen.getAllByRole("button", { name: "Open Recording" })) {
      await user.click(button);
    }
    expect(onNavigate.mock.calls).toEqual([["recording"], ["recording"], ["recording"]]);
    await user.click(screen.getByRole("button", { name: "Open Transcription" }));
    expect(onNavigate).toHaveBeenLastCalledWith("transcription");
    expect(screen.queryByText(/Accessibility/)).not.toBeInTheDocument();
  });

  it("shows Windows privacy guidance without a permission badge and opens Settings", async () => {
    render(<AdvancedSection />);
    expect(screen.getByText("Microphone privacy")).toBeInTheDocument();
    expect(screen.getByText("Windows Settings → Privacy → Microphone must allow desktop apps.")).toBeInTheDocument();
    expect(screen.queryByText("Granted")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Open Windows Settings" }));
    expect(invokeMock).toHaveBeenCalledWith("open_microphone_settings");
  });

  it("opens Accessibility settings from the macOS quick fixes", async () => {
    platformMock.isMacOS = true;
    const user = userEvent.setup();
    render(<AdvancedSection />);

    await user.click(screen.getAllByRole("button", { name: "Open Accessibility settings" })[0]);

    expect(invokeMock).toHaveBeenCalledWith("open_accessibility_settings");
    expect(
      screen.getByText("Lets your shortcut work in any app and pastes your text."),
    ).toBeInTheDocument();
  });
});
