import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReactNode } from "react";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  throwInAppContainer: { current: false },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mocks.invoke(...args),
}));

vi.mock("@/components/AppContainer", () => ({
  AppContainer: () => {
    if (mocks.throwInAppContainer.current) throw new Error("App render exploded");
    return <div>App container</div>;
  },
}));

vi.mock("@/components/AppToaster", () => ({ AppToaster: () => null }));
vi.mock("@/components/ui/tooltip", () => ({
  TooltipProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/contexts/LicenseContext", () => ({
  LicenseProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/contexts/ReadinessContext", () => ({
  ReadinessProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/contexts/SettingsContext", () => ({
  SettingsProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/contexts/ModelManagementContext", () => ({
  ModelManagementProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/contexts/ModelAvailabilityContext", () => ({
  ModelAvailabilityProvider: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("@/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));
vi.mock("@/state/writingSettings", () => ({
  useWritingSettings: { getState: () => ({ reload: vi.fn() }) },
}));
vi.mock("@/hooks/useTheme", () => ({ useTheme: vi.fn() }));

import App from "@/App";
import { AppErrorBoundary } from "@/components/ErrorBoundary";
import { reportFrontendError } from "@/lib/reportFrontendError";

function Broken(): never {
  throw new Error("Boundary exploded");
}

describe("reportFrontendError", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.invoke.mockResolvedValue(undefined);
    mocks.throwInAppContainer.current = false;
    vi.spyOn(console, "error").mockImplementation(() => undefined);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("reports the render error caught by an AppErrorBoundary", async () => {
    render(
      <AppErrorBoundary onError={reportFrontendError}>
        <Broken />
      </AppErrorBoundary>,
    );

    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("report_frontend_error", {
        name: "Error",
        message: "Boundary exploded",
      }),
    );
  });

  it("is wired into the app-level boundary that shadows the root boundary", async () => {
    mocks.throwInAppContainer.current = true;
    render(<App />);

    expect(await screen.findByText("Something went wrong")).toBeInTheDocument();
    await waitFor(() =>
      expect(mocks.invoke).toHaveBeenCalledWith("report_frontend_error", {
        name: "Error",
        message: "App render exploded",
      }),
    );
  });
});
