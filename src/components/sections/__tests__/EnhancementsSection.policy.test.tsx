import { render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { EnhancementsSection } from "../EnhancementsSection";
import { SettingsProvider } from "@/contexts/SettingsContext";
import { defaultWritingSettings } from "@/types/writing";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@/contexts/ReadinessContext", () => ({ useReadinessState: () => null }));
vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => ({ status: { status: "licensed" } }),
}));
vi.mock("@/utils/keyring", () => ({
  hasApiKey: vi.fn().mockResolvedValue(true),
  getApiKey: vi.fn().mockResolvedValue(null),
  saveApiKey: vi.fn(),
  removeApiKey: vi.fn(),
}));

let onDeviceProviders: string[] = [];

beforeEach(() => {
  onDeviceProviders = [];
  vi.mocked(listen).mockResolvedValue(vi.fn());
  vi.mocked(invoke).mockReset();
  vi.mocked(invoke).mockImplementation(async (command) => {
    if (command === "get_enterprise_policy") return { local_only: true, disable_cloud_polish: true };
    if (command === "get_settings") return { speech_language: "en", final_text_language: "same_as_transcript" };
    if (command === "list_ai_providers") return [];
    if (command === "get_ai_settings") {
      return {
        enabled: true,
        provider: "custom",
        model: "llama",
        hasApiKey: true,
        modelsByProvider: { custom: "llama" },
        onDeviceProviders,
      };
    }
    if (command === "get_writing_settings") return defaultWritingSettings;
    if (command === "get_enhancement_options") return { preset: "CleanDictation" };
    return undefined;
  });
});

const show = () =>
  render(
    <SettingsProvider>
      <EnhancementsSection />
    </SettingsProvider>,
  );

describe("Polish with a custom server under a cloud block", () => {
  it("shows a remote address as blocked and can't be turned on", async () => {
    show();
    expect(await screen.findByText("Blocked")).toBeInTheDocument();
    expect(screen.getByText("Off in Local-only")).toBeInTheDocument();
    expect(screen.queryByText("Ready")).not.toBeInTheDocument();
    const polish = screen.getByRole("switch", { name: "Polish" });
    expect(polish).not.toBeChecked();
    expect(polish).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("switch", { name: "Keep my words" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("switch", { name: "Use nearby text" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("button", { name: "Choose provider and model" })).toBeEnabled();
  });

  it("leaves a server on this computer ready", async () => {
    onDeviceProviders = ["custom"];
    show();
    expect(await screen.findByText("Ready")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole("switch", { name: "Polish" })).toBeChecked());
    expect(screen.queryByText("Off in Local-only")).not.toBeInTheDocument();
    expect(invoke).not.toHaveBeenCalledWith("probe_agent_cli", expect.anything());
  });
});
