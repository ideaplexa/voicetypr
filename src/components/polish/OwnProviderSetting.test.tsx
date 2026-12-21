import { render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { OwnProviderSetting } from "@/components/polish/OwnProviderSetting";
import { useEnhancementsStore } from "@/state/enhancements";

const props = {
  enabled: false,
  hasSelectedModel: true,
  providerName: "Antigravity",
  modelName: "Default",
  reasoningName: "Low",
  connectionLabel: "Local agent",
  onCheckedChange: vi.fn(),
  onOpenProviderSetup: vi.fn(),
};

beforeEach(() => useEnhancementsStore.getState().clearPolishError());

it("shows the curated CLI sign-in command for local-agent auth failures", () => {
  useEnhancementsStore.getState().setPolishError("auth", "Sign in required — run agy login");
  render(<OwnProviderSetting {...props} />);

  expect(screen.getByText("Sign in required — run agy login")).toBeTruthy();
  expect(screen.queryByText(/API key was rejected/)).toBeNull();
});

it("keeps API-key guidance for cloud provider auth failures", () => {
  useEnhancementsStore.getState().setPolishError("auth", "Please check your AI API key in settings.");
  render(<OwnProviderSetting {...props} />);

  expect(screen.getByText(/API key was rejected/)).toBeTruthy();
});
