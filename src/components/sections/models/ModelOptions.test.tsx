import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cloudCapabilityLabel } from "./cloudCapabilities";
import { ModelOptions } from "./ModelOptions";

const mocks = vi.hoisted(() => ({
  updateSettings: vi.fn(),
  invoke: vi.fn(),
  settings: {} as Record<string, unknown>,
  polishOn: false,
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mocks.settings,
    updateSettings: mocks.updateSettings,
    refreshSettings: vi.fn(),
  }),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));
vi.mock("@/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));

const renderOptions = (engine: "gemini" | "openai") =>
  render(
    <ModelOptions
      engine={engine}
      modelName={engine}
      activeLanguage="en"
      isEnglishOnlyModel={false}
    />,
  );

describe("Gemini cleanup option", () => {
  beforeEach(() => {
    mocks.settings = {};
    mocks.polishOn = false;
    mocks.updateSettings.mockReset().mockResolvedValue(undefined);
    mocks.invoke.mockReset().mockImplementation(async (command: unknown) =>
      command === "get_ai_settings" ? { enabled: mocks.polishOn } : null,
    );
  });

  it("is off until the user turns it on", async () => {
    renderOptions("gemini");
    const toggle = screen.getByRole("switch", { name: "Gemini cleanup" });
    expect(toggle).not.toBeChecked();
    await userEvent.click(toggle);
    expect(mocks.updateSettings).toHaveBeenCalledWith({ gemini_native_cleanup: true });
  });

  it("does not warn when only Polish is on", async () => {
    mocks.polishOn = true;
    renderOptions("gemini");
    await waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith("get_ai_settings"));
    expect(screen.queryByText(/cleaned twice/)).not.toBeInTheDocument();
    expect(screen.queryByText("Polish already handles this.")).not.toBeInTheDocument();
  });

  it("warns about double cleanup when Polish and Gemini cleanup are both on", async () => {
    mocks.polishOn = true;
    mocks.settings = { gemini_native_cleanup: true };
    renderOptions("gemini");
    expect(await screen.findByText(/cleaned twice/)).toBeInTheDocument();
  });

  it("is offered for Gemini only", () => {
    renderOptions("openai");
    expect(screen.queryByRole("switch", { name: "Gemini cleanup" })).not.toBeInTheDocument();
  });
});

describe("cloud delivery labels", () => {
  it("says Muse delivers turns, not live words", () => {
    expect(cloudCapabilityLabel("muse")).toBe("Live turns · File");
    expect(cloudCapabilityLabel("deepgram")).toBe("Live · File");
  });
});
