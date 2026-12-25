import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LicenseStatus } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("sonner", () => ({
  toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() },
}));

import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { LicenseProvider, useLicense } from "./LicenseContext";
import { AccountSection } from "@/components/sections/AccountSection";

const SECRET_KEY = "SUPER-SECRET-LICENSE-KEY-XYZ";

const licensedStatus: LicenseStatus = {
  status: "licensed",
  trial_days_left: undefined,
  license_type: "lifetime",
  expires_at: "2027-01-01T00:00:00Z",
};

function createDeferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  const promise = new Promise<T>((resolvePromise) => {
    resolve = resolvePromise;
  });
  return { promise, resolve };
}

function LoadingProbe() {
  const { isLoading, revalidateLicense, deactivateLicense } = useLicense();
  return (
    <>
      <span data-testid="license-loading">{String(isLoading)}</span>
      <button type="button" onClick={deactivateLicense}>
        Deactivate
      </button>
      <button type="button" onClick={revalidateLicense}>
        Revalidate
      </button>
    </>
  );
}

function Probe() {
  useLicense();
  return null;
}

function LicenseActionsProbe() {
  const {
    status,
    checkFailed,
    isLoading,
    checkStatus,
    activateLicense,
    restoreLicense,
    startTrial,
  } = useLicense();
  return (
    <>
      <span data-testid="license-status">{status?.status ?? "none"}</span>
      <span data-testid="license-check-failed">{String(checkFailed)}</span>
      <span data-testid="license-action-loading">{String(isLoading)}</span>
      <button type="button" onClick={() => void checkStatus()}>Check status</button>
      <button type="button" onClick={() => void activateLicense("VT-KEY", { quiet: true })}>Activate</button>
      <button type="button" onClick={() => void restoreLicense()}>Restore</button>
      <button type="button" onClick={() => void startTrial("Tester", "tester@example.com", { quiet: true })}>Start trial</button>
    </>
  );
}

function RevalidationProbe() {
  const { status, revalidateLicense } = useLicense();
  return (
    <>
      <span>{status?.verification_state ?? "none"}</span>
      <button type="button" onClick={revalidateLicense}>
        Revalidate
      </button>
    </>
  );
}

describe("LicenseContext", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("shows the licence another Voicetypr process changed without checking again", async () => {
    vi.mocked(invoke).mockResolvedValue({ ...licensedStatus, verification_state: "offline_grace" });
    render(
      <LicenseProvider>
        <RevalidationProbe />
      </LicenseProvider>,
    );
    await screen.findByText("offline_grace");

    await emit("license-status-changed", { ...licensedStatus, verification_state: "verified" });

    await screen.findByText("verified");
    expect(vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_license_status")).toHaveLength(1);
  });

  it("marks the shown licence as unchecked when a recheck fails", async () => {
    vi.mocked(invoke).mockResolvedValue(licensedStatus);
    function FailedProbe() {
      const { checkFailed, revalidateLicense } = useLicense();
      return (
        <button type="button" onClick={revalidateLicense}>
          {checkFailed ? "check failed" : "checked"}
        </button>
      );
    }
    render(
      <LicenseProvider>
        <FailedProbe />
      </LicenseProvider>,
    );
    await screen.findByRole("button", { name: "checked" });
    vi.mocked(invoke).mockRejectedValue("Voicetypr couldn't read its saved license details. Restart Voicetypr and try again.");

    fireEvent.click(screen.getByRole("button", { name: "checked" }));

    await screen.findByRole("button", { name: "check failed" });
  });

  it("keeps a recheck that finishes after a pushed result as the newest", async () => {
    vi.mocked(invoke).mockResolvedValue(licensedStatus);
    render(
      <LicenseProvider>
        <LoadingProbe />
      </LicenseProvider>,
    );
    await waitFor(() => expect(screen.getByTestId("license-loading")).toHaveTextContent("false"));
    const pending = createDeferred<LicenseStatus>();
    vi.mocked(invoke).mockImplementation(() => pending.promise);
    fireEvent.click(screen.getByRole("button", { name: "Revalidate" }));
    await waitFor(() => expect(screen.getByTestId("license-loading")).toHaveTextContent("true"));

    await emit("license-status-changed", null);
    pending.resolve(licensedStatus);

    await waitFor(() => expect(screen.getByTestId("license-loading")).toHaveTextContent("false"));
  });

  it("allows re-entering an existing key after an unreadable saved license without a reset", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "check_license_status") {
        throw new Error(
          "Your saved license could not be read. The saved entry has not been deleted.",
        );
      }
      if (command === "activate_license") return licensedStatus;
      throw new Error(`Unexpected command: ${command}`);
    });

    render(
      <LicenseProvider>
        <AccountSection />
      </LicenseProvider>,
    );

    expect(await screen.findByText("Couldn’t check your license")).toBeInTheDocument();
    expect(screen.queryByText("Trial ended")).not.toBeInTheDocument();
    expect(screen.queryByText("Loading...")).not.toBeInTheDocument();
    fireEvent.change(screen.getByPlaceholderText("Enter license key"), {
      target: { value: SECRET_KEY },
    });
    fireEvent.click(screen.getByRole("button", { name: "Activate" }));

    expect(await screen.findByText("Voicetypr Pro · lifetime")).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("activate_license", { licenseKey: SECRET_KEY });
    expect(screen.queryByText("Couldn’t check your license")).not.toBeInTheDocument();
    expect(screen.queryByPlaceholderText("Enter license key")).not.toBeInTheDocument();
    expect(
      vi
        .mocked(invoke)
        .mock.calls.every(
          ([command]) => command === "check_license_status" || command === "activate_license",
        ),
    ).toBe(true);
  });

  it("never logs the license key when checking status", async () => {
    // A payload from an older backend that still carried the key.
    vi.mocked(invoke).mockResolvedValue({ ...licensedStatus, license_key: SECRET_KEY });

    const debugSpy = vi.spyOn(console, "debug").mockImplementation(() => {});

    render(
      <LicenseProvider>
        <Probe />
      </LicenseProvider>,
    );

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("check_license_status"));

    // Give the awaited resolution + the post-invoke debug log a tick to flush.
    await waitFor(() =>
      expect(
        debugSpy.mock.calls.some((c) => JSON.stringify(c).includes("License status received")),
      ).toBe(true),
    );

    for (const call of debugSpy.mock.calls) {
      expect(JSON.stringify(call)).not.toContain(SECRET_KEY);
    }

    // Sanity: the non-secret status fields ARE still logged (proves the check
    // ran and that we redacted rather than silencing the log entirely).
    const receivedLog = debugSpy.mock.calls.find((c) =>
      JSON.stringify(c).includes("License status received"),
    );
    expect(receivedLog).toBeDefined();
    const serialized = JSON.stringify(receivedLog);
    expect(serialized).toContain('"status":"licensed"');
    expect(serialized).toContain('"license_type":"lifetime"');
  });

  it("revalidates explicitly and replaces offline-grace metadata", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "revalidate_license") {
        return { ...licensedStatus, verification_state: "verified" };
      }
      return { ...licensedStatus, verification_state: "offline_grace" };
    });

    render(
      <LicenseProvider>
        <RevalidationProbe />
      </LicenseProvider>,
    );

    expect(await screen.findByText("offline_grace")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Revalidate" }));

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("revalidate_license"));
    expect(await screen.findByText("verified")).toBeInTheDocument();
  });

  it("keeps loading while stale revalidation completes after deactivation", async () => {
    const initialStatus: LicenseStatus = { ...licensedStatus, verification_state: "offline_grace" };
    const deactivateRequest = createDeferred<undefined>();
    const staleRevalidationRequest = createDeferred<LicenseStatus>();
    const latestCheckRequest = createDeferred<LicenseStatus>();
    let statusCheckCount = 0;

    vi.mocked(invoke).mockImplementation((command) => {
      if (command === "check_license_status") {
        statusCheckCount += 1;
        return statusCheckCount === 1 ? Promise.resolve(initialStatus) : latestCheckRequest.promise;
      }
      if (command === "deactivate_license") return deactivateRequest.promise;
      if (command === "revalidate_license") return staleRevalidationRequest.promise;
      throw new Error(`Unexpected command: ${command}`);
    });

    render(
      <LicenseProvider>
        <LoadingProbe />
      </LicenseProvider>,
    );

    await waitFor(() => expect(invoke).toHaveBeenCalledWith("check_license_status"));
    await waitFor(() => expect(screen.getByTestId("license-loading").textContent).toBe("false"));

    fireEvent.click(screen.getByRole("button", { name: "Deactivate" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("deactivate_license"));

    fireEvent.click(screen.getByRole("button", { name: "Revalidate" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("revalidate_license"));
    await waitFor(() => expect(screen.getByTestId("license-loading").textContent).toBe("true"));

    deactivateRequest.resolve(undefined);
    await waitFor(() =>
      expect(
        vi.mocked(invoke).mock.calls.filter(([command]) => command === "check_license_status"),
      ).toHaveLength(2),
    );

    staleRevalidationRequest.resolve({ ...licensedStatus, verification_state: "verified" });
    await waitFor(() => expect(screen.getByTestId("license-loading").textContent).toBe("true"));

    latestCheckRequest.resolve({ ...licensedStatus, verification_state: "verified" });
    await waitFor(() => expect(screen.getByTestId("license-loading").textContent).toBe("false"));
  });
  it.each([
    ["Invalid license key", "That key didn’t work. Check it against your receipt email."],
    ["License is already activated on another device", "This key is already in use on another Mac. Deactivate it there first, or write to support@voicetypr.com."],
    ["Maximum number of devices reached", "This key is on as many devices as it covers. Free one up in Manage license, or write to support@voicetypr.com."],
  ])("explains a failed activation (%s) in plain words to the key window, without a toast", async (raw, friendly) => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "check_license_status") return { status: "none" };
      if (command === "activate_license") throw new Error(raw);
      return null;
    });
    function ActivateProbe() {
      const { activateLicense } = useLicense();
      const [message, setMessage] = useState<string | null>(null);
      return (
        <>
          <button onClick={() => void activateLicense("VT-KEY", { quiet: true }).then(setMessage)}>Activate</button>
          <p data-testid="activation-error">{message}</p>
        </>
      );
    }
    render(<LicenseProvider><ActivateProbe /></LicenseProvider>);
    fireEvent.click(screen.getByText("Activate"));
    await waitFor(() => expect(screen.getByTestId("activation-error").textContent).toBe(friendly));
    const { toast } = await import("sonner");
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("clears a stored license-check failure after successful trial, activation, and restore", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "check_license_status") throw new Error("offline");
      if (command === "start_trial") return { status: "trial", trial_days_left: 14 };
      if (command === "activate_license" || command === "restore_license") return licensedStatus;
      return null;
    });
    render(
      <LicenseProvider>
        <LicenseActionsProbe />
      </LicenseProvider>,
    );

    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("true"));
    fireEvent.click(screen.getByRole("button", { name: "Start trial" }));
    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("false"));

    fireEvent.click(screen.getByRole("button", { name: "Check status" }));
    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("true"));
    fireEvent.click(screen.getByRole("button", { name: "Activate" }));
    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("false"));

    fireEvent.click(screen.getByRole("button", { name: "Check status" }));
    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("true"));
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(screen.getByTestId("license-check-failed")).toHaveTextContent("false"));
  });

  it.each([
    ["Activate", "activate_license"],
    ["Restore", "restore_license"],
  ] as const)("%s supersedes an older in-flight license status check", async (buttonName, command) => {
    const staleCheck = createDeferred<LicenseStatus>();
    let checkCount = 0;
    vi.mocked(invoke).mockImplementation(async (invokedCommand) => {
      if (invokedCommand === "check_license_status") {
        checkCount += 1;
        return checkCount === 1 ? { status: "none" } : staleCheck.promise;
      }
      if (invokedCommand === command) return licensedStatus;
      return null;
    });
    render(
      <LicenseProvider>
        <LicenseActionsProbe />
      </LicenseProvider>,
    );
    await waitFor(() => expect(checkCount).toBe(1));

    fireEvent.click(screen.getByRole("button", { name: "Check status" }));
    fireEvent.click(screen.getByRole("button", { name: buttonName }));
    await waitFor(() => expect(screen.getByTestId("license-status")).toHaveTextContent("licensed"));

    staleCheck.resolve({ status: "none" });
    await waitFor(() =>
      expect(screen.getByTestId("license-action-loading")).toHaveTextContent("false"),
    );
    expect(screen.getByTestId("license-status")).toHaveTextContent("licensed");
  });
});
