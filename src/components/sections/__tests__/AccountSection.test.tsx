import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AccountSection } from "../AccountSection";
import { focusLicenseKeyOnOpen } from "../LicenseRequiredNotice";

const mockUseLicense = vi.fn();
const revalidateLicense = vi.fn();

vi.mock("@/contexts/LicenseContext", () => ({
  useLicense: () => mockUseLicense(),
}));

vi.mock("@tauri-apps/plugin-shell", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  ask: vi.fn(),
}));

vi.mock("sonner", () => ({
  toast: { error: vi.fn() },
}));

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: { onboarding_completed: true },
    updateSettings: vi.fn().mockResolvedValue(undefined),
  }),
}));

describe("AccountSection license verification", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockUseLicense.mockReturnValue({
      status: {
        status: "licensed",
        license_type: "pro",
        license_key: "VT-TEST-LICENSE-1234",
        expires_at: "89 days offline remaining",
        verification_state: "needs_revalidation",
      },
      isLoading: false,
      checkStatus: vi.fn(),
      revalidateLicense,
      activateLicense: vi.fn(),
      deactivateLicense: vi.fn(),
      openPurchasePage: vi.fn(),
    });
  });

  it("keeps Pro active and offers revalidation instead of showing Trial Expired", () => {
    render(<AccountSection />);

    expect(screen.getByText("Pro Licensed")).toBeInTheDocument();
    expect(screen.getByText("License verification still unavailable")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "License" })).toBeInTheDocument();
    expect(screen.queryByText("Reset app / start over")).not.toBeInTheDocument();
    expect(
      screen.getByText("Offline access remains available. Your paid license has not expired."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Trial Expired")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Revalidate now" }));
    expect(revalidateLicense).toHaveBeenCalledTimes(1);
  });

  it("keeps revalidation reachable after a verified runtime status reaches its deadline", () => {
    mockUseLicense.mockReturnValue({
      status: {
        status: "licensed",
        license_type: "pro",
        license_key: "VT-TEST-LICENSE-1234",
        verification_state: "verified",
        verification_expires_at: "2026-07-24T00:00:00Z",
      },
      isLoading: false,
      checkStatus: vi.fn(),
      revalidateLicense,
      activateLicense: vi.fn(),
      deactivateLicense: vi.fn(),
      openPurchasePage: vi.fn(),
    });

    render(<AccountSection />);

    fireEvent.click(screen.getByRole("button", { name: "Revalidate License" }));
    expect(revalidateLicense).toHaveBeenCalledTimes(1);
  });
});

describe("AccountSection when dictation is blocked", () => {
  const openPurchasePage = vi.fn();
  const checkStatus = vi.fn();
  const withStatus = (status: object) =>
    mockUseLicense.mockReturnValue({
      status,
      isLoading: false,
      checkStatus,
      revalidateLicense: vi.fn(),
      activateLicense: vi.fn(),
      deactivateLicense: vi.fn(),
      openPurchasePage,
    });

  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("says once that the trial has ended, with one Buy now button", () => {
    withStatus({ status: "expired", trial_days_left: 0 });
    render(<AccountSection />);

    expect(screen.getAllByText("Your free trial has ended")).toHaveLength(1);
    expect(screen.queryByText("Trial Expired")).toBeNull();
    expect(
      screen.getByText("Buy Voicetypr to keep dictating, or enter the key you already have."),
    ).toBeInTheDocument();
    expect(screen.queryByText(/upgrade/i)).toBeNull();
    expect(screen.getAllByRole("button", { name: /buy/i })).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Buy now" }));
    expect(openPurchasePage).toHaveBeenCalledTimes(1);
  });

  it("never says the trial ended when no trial or license could be confirmed", () => {
    withStatus({ status: "none" });
    render(<AccountSection />);

    expect(screen.getByText("No active trial or license on this device")).toBeInTheDocument();
    expect(screen.queryByText("No License")).toBeNull();
    expect(screen.queryByText(/trial has ended/i)).toBeNull();
    expect(screen.getAllByRole("button", { name: /buy/i })).toHaveLength(1);
  });

  it("focuses the key field when setup's I have a key opened the page", () => {
    withStatus({ status: "expired", trial_days_left: 0 });
    focusLicenseKeyOnOpen();
    render(<AccountSection />);

    expect(screen.getByLabelText("Have a license key?")).toHaveFocus();
  });

  it("leaves focus alone when the page is opened any other way", () => {
    withStatus({ status: "expired", trial_days_left: 0 });
    render(<AccountSection />);

    expect(screen.getByLabelText("Have a license key?")).not.toHaveFocus();
  });

  it("rechecks the licence when the page opens, so the message follows the native state", () => {
    withStatus({ status: "trial", trial_days_left: 5 });
    render(<AccountSection />);

    expect(checkStatus).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(/trial has ended/i)).toBeNull();
  });
});
