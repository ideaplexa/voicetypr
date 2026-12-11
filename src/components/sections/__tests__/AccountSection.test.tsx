import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ask } from "@tauri-apps/plugin-dialog";
import { open } from "@tauri-apps/plugin-shell";
import { AccountSection } from "../AccountSection";
import { clearLicenseReason, showLicenseReason } from "@/lib/license-reason";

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

  it("keeps Pro active and offers revalidation instead of showing Trial ended", () => {
    render(<AccountSection />);

    expect(screen.getByText("Voicetypr Pro · lifetime")).toBeInTheDocument();
    expect(screen.getByText("Couldn’t verify your license. Connect to the internet, then recheck.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "License" })).toBeInTheDocument();
    expect(screen.queryByText("Reset app / start over")).not.toBeInTheDocument();
    expect(screen.queryByText("pro", { exact: true })).not.toBeInTheDocument();
    expect(screen.queryByText("Trial ended")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Recheck" }));
    expect(revalidateLicense).toHaveBeenCalledTimes(1);
  });

  it("keeps revalidation reachable after a verified runtime status reaches its deadline", () => {
    mockUseLicense.mockReturnValue({
      status: {
        status: "licensed",
        license_type: "pro",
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

    fireEvent.click(screen.getByRole("button", { name: "Recheck" }));
    expect(revalidateLicense).toHaveBeenCalledTimes(1);
  });
  it("activates a trimmed license key and retains purchase access", async () => {
    const activateLicense = vi.fn().mockResolvedValue(undefined);
    const openPurchasePage = vi.fn();
    mockUseLicense.mockReturnValue({
      ...mockUseLicense(),
      status: { status: "trial", trial_days_left: 2 },
      activateLicense,
      openPurchasePage,
    });
    render(<AccountSection />);
    fireEvent.change(screen.getByRole("textbox", { name: "License key" }), {
      target: { value: "  VT-KEY  " },
    });
    fireEvent.click(screen.getByRole("button", { name: "Activate" }));
    await waitFor(() => expect(activateLicense).toHaveBeenCalledWith("VT-KEY"));
    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "License key" })).toHaveValue(""),
    );
    fireEvent.click(screen.getByRole("button", { name: "Buy now" }));
    expect(openPurchasePage).toHaveBeenCalledTimes(1);
    const keyWindow = await screen.findByRole("dialog", { name: "Activate your license" });
    await waitFor(() => expect(within(keyWindow).getByRole("textbox", { name: "License key" })).toHaveFocus());
    expect(within(keyWindow).getByRole("button", { name: "Recheck" })).toBeInTheDocument();
  });

  it("says once why a shortcut press opened License, and only while there is no trial or license", () => {
    showLicenseReason("shortcut-before-trial");
    try {
      const reasonLine = "You pressed your shortcut. Dictation starts with a 7-day trial or a license.";
      const { rerender } = render(<AccountSection />);
      expect(screen.queryByText(reasonLine)).not.toBeInTheDocument();

      mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "none" } });
      rerender(<AccountSection />);
      expect(screen.getAllByText(reasonLine)).toHaveLength(1);

      mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "trial", trial_days_left: 7 } });
      rerender(<AccountSection />);
      expect(screen.queryByText(reasonLine)).not.toBeInTheDocument();

      clearLicenseReason();
      rerender(<AccountSection />);
      expect(screen.queryByText(reasonLine)).not.toBeInTheDocument();
    } finally {
      clearLicenseReason();
    }
  });

  it("opens the existing license management portal from an unlicensed state", async () => {
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "none" } });
    render(<AccountSection />);
    fireEvent.click(screen.getByRole("button", { name: "Manage License" }));
    await waitFor(() => expect(open).toHaveBeenCalledWith("https://polar.sh/ideaplexa/portal"));
  });

  it("deactivates only after the existing confirmation", async () => {
    const deactivateLicense = vi.fn().mockResolvedValue(undefined);
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), deactivateLicense });
    vi.mocked(ask).mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    render(<AccountSection />);
    fireEvent.click(screen.getByRole("button", { name: "Deactivate on this Mac" }));
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    expect(deactivateLicense).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Deactivate on this Mac" }));
    await waitFor(() => expect(deactivateLicense).toHaveBeenCalledTimes(1));
    expect(ask).toHaveBeenLastCalledWith(
      "Deactivating your license will make the app unusable.",
      expect.objectContaining({ title: "Deactivate License" }),
    );
  });

  it("never shows an older expiry as current after a failed check", () => {
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "expired" }, checkFailed: true });
    render(<AccountSection />);
    expect(screen.queryByText(/trial ended/i)).toBeNull();
    expect(screen.getByText("Couldn’t check your license")).toBeInTheDocument();
    expect(screen.getByText("Voicetypr couldn’t reach the license server. Check your connection and try again.")).toBeInTheDocument();
  });

  it("keeps Buy now and the key field while a recheck after a failed check runs", () => {
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "expired" }, checkFailed: true, isLoading: true });
    render(<AccountSection />);
    expect(screen.getByRole("button", { name: /buy now/i })).toBeInTheDocument();
    expect(screen.queryByText(/trial ended/i)).toBeNull();
  });

  it("rechecks the licence once when the page opens", () => {
    const checkStatus = vi.fn();
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: { status: "expired" }, checkStatus });
    const view = render(<AccountSection />);
    view.rerender(<AccountSection />);
    expect(checkStatus).toHaveBeenCalledTimes(1);
  });

  it("shows a lifetime plan without expiry and retries status collection", () => {
    const checkStatus = vi.fn();
    const view = render(<AccountSection />);
    expect(screen.getByText("Voicetypr Pro · lifetime")).toBeInTheDocument();
    expect(screen.queryByText("89 days offline remaining")).not.toBeInTheDocument();
    mockUseLicense.mockReturnValue({ ...mockUseLicense(), status: null, checkStatus });
    view.rerender(<AccountSection />);
    fireEvent.click(screen.getByRole("button", { name: "Recheck" }));
    expect(checkStatus).toHaveBeenCalledTimes(1);
  });
});
