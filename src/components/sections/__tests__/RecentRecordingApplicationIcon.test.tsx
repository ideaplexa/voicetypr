import { render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecentRecordingApplicationIcon } from "../RecentRecordingApplicationIcon";

const platform = vi.hoisted(() => ({ isMacOS: true, isWindows: false, isLinux: false }));
const invokeMock = vi.fn();

vi.mock("@/lib/platform", () => platform);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

describe("RecentRecordingApplicationIcon", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    platform.isMacOS = true;
    platform.isWindows = false;
    platform.isLinux = false;
  });

  it("loads a Windows executable icon and falls back to the brand tile on failure", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const processPath = String.raw`C:\Program Files\Example\Example.exe`;
    const icon = "data:image/png;base64,d2luZG93cw==";
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_application_icon") return icon;
      return null;
    });

    const { unmount } = render(
      <RecentRecordingApplicationIcon appName="Example" processPath={processPath} />,
    );
    const badge = screen.getByLabelText("Application: Example");
    await waitFor(() => expect(badge.querySelector("img")).toHaveAttribute("src", icon));
    expect(invokeMock).toHaveBeenCalledWith("get_application_icon", { processPath });
    unmount();

    const failingPath = String.raw`C:\Program Files\Broken\Broken.exe`;
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_application_icon") throw new Error("icon unavailable");
      return null;
    });
    render(<RecentRecordingApplicationIcon appName="Broken" processPath={failingPath} />);
    const failedBadge = screen.getByLabelText("Application: Broken");
    expect(failedBadge.querySelector("img")).not.toBeInTheDocument();
    expect(failedBadge.querySelector('[data-brand="app-generic-app"]')).toBeInTheDocument();
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_application_icon", { processPath: failingPath }),
    );
    expect(failedBadge.querySelector("img")).not.toBeInTheDocument();
  });

  it("keeps the fallback tile when Windows returns no icon", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const processPath = String.raw`C:\Program Files\NoIcon\NoIcon.exe`;
    invokeMock.mockImplementation(async (command: string) => {
      if (command === "get_application_icon") return null;
      return null;
    });

    render(<RecentRecordingApplicationIcon appName="NoIcon" processPath={processPath} />);
    const badge = screen.getByLabelText("Application: NoIcon");
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("get_application_icon", { processPath }),
    );
    expect(badge.querySelector("img")).not.toBeInTheDocument();
    expect(badge.querySelector('[data-brand="app-generic-app"]')).toBeInTheDocument();
  });

  it("does not request an icon without a process path or on unsupported platforms", () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const { rerender } = render(<RecentRecordingApplicationIcon appName="Notepad" />);
    expect(invokeMock).not.toHaveBeenCalledWith("get_application_icon", expect.anything());
    expect(screen.getByLabelText("Application: Notepad").querySelector("img")).not.toBeInTheDocument();

    platform.isMacOS = false;
    platform.isWindows = false;
    platform.isLinux = true;
    rerender(
      <RecentRecordingApplicationIcon
        appName="Notepad"
        processPath={String.raw`C:\Windows\System32\notepad.exe`}
      />,
    );
    expect(invokeMock).not.toHaveBeenCalledWith("get_application_icon", expect.anything());
    expect(screen.getByLabelText("Application: Notepad").querySelector("img")).not.toBeInTheDocument();
  });

  it("tries the app's newest path when the row's own path has no icon", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const stale = String.raw`C:\Apps\Notepad_1\Notepad.exe`;
    const newest = String.raw`C:\Apps\Notepad_2\Notepad.exe`;
    const icon = "data:image/png;base64,bmV3ZXN0";
    invokeMock.mockImplementation(async (_command: string, args?: { processPath?: string }) =>
      args?.processPath === newest ? icon : null,
    );

    render(
      <RecentRecordingApplicationIcon
        appName="Notepad"
        processPath={stale}
        fallbackProcessPath={newest}
      />,
    );
    const badge = screen.getByLabelText("Application: Notepad");
    await waitFor(() => expect(badge.querySelector("img")).toHaveAttribute("src", icon));
    expect(invokeMock).toHaveBeenCalledWith("get_application_icon", { processPath: stale });
  });

  it("drops the previous icon while a new process path is loading", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const firstPath = String.raw`C:\Apps\First.exe`;
    const secondPath = String.raw`C:\Apps\Second.exe`;
    let resolveSecond: (value: string | null) => void = () => {};
    invokeMock.mockImplementation((command: string, args?: { processPath?: string }) => {
      if (command !== "get_application_icon") return Promise.resolve(null);
      if (args?.processPath === firstPath) {
        return Promise.resolve("data:image/png;base64,Zmlyc3Q=");
      }
      return new Promise<string | null>((resolve) => {
        resolveSecond = resolve;
      });
    });

    const { rerender } = render(
      <RecentRecordingApplicationIcon appName="First" processPath={firstPath} />,
    );
    const badge = screen.getByLabelText("Application: First");
    await waitFor(() => expect(badge.querySelector("img")).toBeInTheDocument());

    rerender(<RecentRecordingApplicationIcon appName="First" processPath={secondPath} />);
    expect(badge.querySelector("img")).not.toBeInTheDocument();
    resolveSecond("data:image/png;base64,c2Vjb25k");
    await waitFor(() =>
      expect(badge.querySelector("img")).toHaveAttribute(
        "src",
        "data:image/png;base64,c2Vjb25k",
      ),
    );
  });

  it("uses the cached app icon for a row without a path, ignoring non-PNG data", async () => {
    platform.isMacOS = false;
    platform.isWindows = true;
    const icon = "data:image/png;base64,ZWRnZQ==";
    invokeMock.mockImplementation(async (_command: string, args?: { iconKey?: string }) =>
      args?.iconKey === "edge-key" ? icon : "https://example.invalid/icon.png",
    );

    const { rerender } = render(
      <RecentRecordingApplicationIcon appName="Microsoft Edge" iconKey="edge-key" />,
    );
    const badge = screen.getByLabelText("Application: Microsoft Edge");
    await waitFor(() => expect(badge.querySelector("img")).toHaveAttribute("src", icon));
    expect(invokeMock).toHaveBeenCalledWith("pill_app_icon", { iconKey: "edge-key" });

    rerender(<RecentRecordingApplicationIcon appName="Microsoft Edge" iconKey="bad-key" />);
    await waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("pill_app_icon", { iconKey: "bad-key" }),
    );
    expect(badge.querySelector("img")).not.toBeInTheDocument();
    expect(invokeMock).toHaveBeenCalledTimes(2);
  });
});
