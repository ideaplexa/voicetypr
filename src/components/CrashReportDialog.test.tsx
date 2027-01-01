import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { MockInstance } from "vitest";
import { CrashReportDialog } from "./CrashReportDialog";
import { gatherCrashReportData, submitCrashReport } from "@/utils/crashReport";

vi.mock("@/utils/crashReport", () => ({
  gatherCrashReportData: vi.fn(),
  submitCrashReport: vi.fn(),
}));

const crashData = {
  errorMessage: "Cannot read properties of undefined",
  errorStack: "Error stack",
  componentStack: "Component stack",
  appVersion: "1.0.0",
  platform: "macos",
  osVersion: "15.0",
  architecture: "aarch64",
  currentModel: "base.en",
  deviceId: "device-123",
  timestamp: "2026-04-28T00:00:00.000Z",
  logFileName: "voicetypr-2026-04-28.log",
  logContent: "INFO log line",
  logTruncated: false,
  logStatusNote: "",
  debugRingContent: "",
};

async function submitWithEmail(user: ReturnType<typeof userEvent.setup>) {
  await waitFor(() => expect(screen.getByRole("button", { name: /send report/i })).toBeEnabled());
  await user.type(screen.getByLabelText("Your email"), " sam@example.com ");
  await user.type(screen.getByLabelText(/what were you doing/i), " I opened History ");
  await user.click(screen.getByRole("button", { name: /send report/i }));
}

let writeTextMock: MockInstance<(data: string) => Promise<void>>;

describe("CrashReportDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(gatherCrashReportData).mockResolvedValue(crashData);
    vi.mocked(submitCrashReport).mockResolvedValue({ success: true, message: "Report submitted" });
    if (!navigator.clipboard) {
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText: async () => undefined },
      });
    }
    writeTextMock = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
  });

  it("does not show copy fallback before a submit failure", async () => {
    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />);

    expect(await screen.findByRole("button", { name: /error details/i })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /copy details/i })).not.toBeInTheDocument();
  });

  it("shows a fallback state when crash detail gathering fails", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    vi.mocked(gatherCrashReportData).mockRejectedValueOnce(new Error("invoke failed"));

    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />);

    expect(await screen.findByText(/couldn't collect the error details/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /send report/i })).toBeDisabled();
  });

  it("does not send a crash report we can't reply to", async () => {
    const user = userEvent.setup();
    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />);

    const email = screen.getByLabelText("Your email");
    await waitFor(() => expect(screen.getByRole("button", { name: /send report/i })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: /send report/i }));
    expect(
      screen.getByText("Please enter your email address so we can reply."),
    ).toBeInTheDocument();

    await user.type(email, "sam@example{Enter}");
    expect(screen.getByText("Please enter a valid email address.")).toBeInTheDocument();
    expect(submitCrashReport).not.toHaveBeenCalled();
  });

  it("submits gathered crash data directly to support", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const error = new Error("Cannot read properties of undefined");

    render(<CrashReportDialog error={error} isOpen onClose={onClose} />);

    expect(await screen.findByRole("button", { name: /error details/i })).toBeInTheDocument();
    await submitWithEmail(user);

    await waitFor(() => {
      expect(submitCrashReport).toHaveBeenCalledWith({
        ...crashData,
        email: "sam@example.com",
        message: "I opened History",
      });
    });
    expect(await screen.findByText("Report sent")).toBeInTheDocument();
    expect(screen.getByText(/sam@example\.com/)).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Done" }));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("keeps the dialog open when crash submit fails", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    vi.mocked(gatherCrashReportData).mockResolvedValueOnce({
      ...crashData,
      errorMessage: "Boom",
    });
    vi.mocked(submitCrashReport).mockResolvedValueOnce({
      success: false,
      message: "Too many reports. Please try again later.",
    });

    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={onClose} />);

    expect(screen.queryByRole("button", { name: /copy details/i })).not.toBeInTheDocument();
    await submitWithEmail(user);

    expect(
      await screen.findByText("Too many reports. Please try again later."),
    ).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /copy details/i })).toBeEnabled();
    expect(screen.getByLabelText("Your email")).toHaveValue("sam@example.com");

    await user.click(screen.getByRole("button", { name: /copy details/i }));
    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledWith(expect.stringContaining("INFO log line"));
    });
  });

  it("retains collected diagnostics in the copied fallback details", async () => {
    const user = userEvent.setup();
    vi.mocked(gatherCrashReportData).mockResolvedValueOnce({
      ...crashData,
      logContent: "",
      logStatusNote: "No log file found.",
      debugRingContent: "DEBUG REC TIMING start=12ms",
      systemSpecsError: "command get_system_specs panicked | in sysinfo",
    });
    vi.mocked(submitCrashReport).mockResolvedValueOnce({
      success: false,
      message: "Network unavailable",
    });

    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />);

    // Diagnostics readiness: Submit enables once the gathered crash data lands.
    await waitFor(() => expect(screen.getByRole("button", { name: /send report/i })).toBeEnabled());
    await submitWithEmail(user);
    await user.click(await screen.findByRole("button", { name: /copy details/i }));

    await waitFor(() => {
      expect(writeTextMock).toHaveBeenCalledTimes(1);
    });
    const copied = writeTextMock.mock.calls[0][0];
    expect(copied).toContain("DEBUG REC TIMING start=12ms");
    expect(copied).toContain("command get_system_specs panicked | in sysinfo");
    expect(copied).toContain("No log file found.");
    expect(copied).toContain("I opened History");
  });

  it("clears failed-submit fallback between dialog sessions", async () => {
    const user = userEvent.setup();
    vi.mocked(submitCrashReport).mockResolvedValueOnce({
      success: false,
      message: "Too many reports. Please try again later.",
    });

    const { rerender } = render(
      <CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />,
    );

    expect(await screen.findByRole("button", { name: /error details/i })).toBeInTheDocument();
    await submitWithEmail(user);
    expect(await screen.findByRole("button", { name: /copy details/i })).toBeEnabled();

    await user.click(screen.getByRole("button", { name: "Cancel" }));
    vi.mocked(gatherCrashReportData).mockResolvedValueOnce({
      ...crashData,
      errorMessage: "New boom",
    });
    rerender(<CrashReportDialog error={new Error("New boom")} isOpen={false} onClose={vi.fn()} />);
    rerender(<CrashReportDialog error={new Error("New boom")} isOpen onClose={vi.fn()} />);

    expect(screen.queryByRole("button", { name: /copy details/i })).not.toBeInTheDocument();
    await user.click(await screen.findByRole("button", { name: /error details/i }));
    expect(await screen.findByText(/New boom/)).toBeInTheDocument();
  });

  it("sends a report without a description", async () => {
    const user = userEvent.setup();
    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={vi.fn()} />);

    await waitFor(() => expect(screen.getByRole("button", { name: /send report/i })).toBeEnabled());
    await user.type(screen.getByLabelText("Your email"), "sam@example.com{Enter}");

    expect(await screen.findByText("Report sent")).toBeInTheDocument();
  });

  it("stays open until a report that is being sent has an outcome", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    let finish: (result: { success: boolean; message: string }) => void = () => undefined;
    vi.mocked(submitCrashReport).mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );

    render(<CrashReportDialog error={new Error("Boom")} isOpen onClose={onClose} />);
    await submitWithEmail(user);

    expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
    await user.keyboard("{Escape}");
    expect(onClose).not.toHaveBeenCalled();

    finish({ success: true, message: "Report submitted" });
    expect(await screen.findByText("Report sent")).toBeInTheDocument();
  });
});
