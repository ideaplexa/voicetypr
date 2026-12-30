import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { OwnProviderSetting } from "@/components/polish/OwnProviderSetting";
import { useEnhancementsStore } from "@/state/enhancements";

const props = {
  providerId: "agy",
  providerName: "Antigravity",
  modelName: "Default",
  reasoningName: "Low",
  connectionLabel: "App on this computer",
  status: "ready" as const,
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
  fireEvent.click(screen.getByRole("button", { name: "Update key" }));
  expect(props.onOpenProviderSetup).toHaveBeenCalledOnce();
});

it("shows the provider brand, model, unified status, and one change action", () => {
  const { container } = render(<OwnProviderSetting {...props} status="update_required" />);

  expect(container.querySelector('[data-brand="provider-agy"]')).toBeTruthy();
  expect(screen.getByText("Polish with")).toBeTruthy();
  expect(screen.getByText("Antigravity")).toBeTruthy();
  expect(screen.getByText(/Default · Low/)).toBeTruthy();
  expect(screen.getByText("Update required")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Choose provider and model" })).toHaveTextContent("Change");
});
