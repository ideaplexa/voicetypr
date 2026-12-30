import { mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { AppContainer } from "@/components/AppContainer";
import { continueSetup, savedResumeStep, setupLeftForLater } from "@/components/onboarding/setupSteps";
import { ModelManagementProvider } from "@/contexts/ModelManagementContext";
import { SettingsProvider } from "@/contexts/SettingsContext";

const { home, notify, read, license } = vi.hoisted(() => ({
  license: { status: "licensed" },
  home: vi.fn(() => <p>Home</p>),
  notify: vi.fn(),
  read: vi.fn(),
}));
vi.mock("@/components/AppShell", () => ({ AppShell: home }));
vi.mock("@/components/PrivacyConsentDialog", () => ({ PrivacyConsentDialog: () => null }));
vi.mock("@/components/UpdateAnnouncementDialog", () => ({ UpdateAnnouncementDialog: () => null }));
vi.mock("@/components/app/useAppBootstrap", () => ({ useAppBootstrap: () => ({}) }));
vi.mock("@/components/app/useAppEvents", () => ({ useAppEvents: () => {} }));
vi.mock("@/hooks/useInAppRecordingHotkey", () => ({ useInAppRecordingHotkey: () => {} }));
vi.mock("@/contexts/ReadinessContext", () => ({ useReadiness: () => ({
  checkAccessibilityPermission: vi.fn(), checkMicrophonePermission: vi.fn(),
}) }));
vi.mock("@/services/updateService", () => ({ updateService: { requestNotificationPermission: notify } }));
vi.mock("@/contexts/LicenseContext", () => ({ useLicense: () => ({ status: license }) }));
vi.mock("@/contexts/ModelAvailabilityContext", () => ({
  useModelAvailabilityContext: () => ({ hasModels: false, checkModels: vi.fn() }),
}));

const commands: string[] = [];
beforeAll(async () => {
  // Pre-warm lazy OnboardingDesktop transform so parallel Vitest runs do not
  // race Testing Library's 1 s findByRole timeout on first dynamic import.
  await import("@/components/onboarding/OnboardingDesktop");
});

beforeEach(() => {
  localStorage.clear();
  commands.length = 0;
  read.mockReset();
  license.status = "licensed";
  mockIPC((command) => {
    commands.push(command);
    if (command === "get_settings") return read();
    if (command === "get_model_status") return { models: [] };
    if (command === "get_telemetry_status") return { enabled: false, consent_required: false };
    if (command === "get_shortcut_settings") return { bindings: [] };
    return null;
  });
});

function launch() {
  render(<SettingsProvider><ModelManagementProvider><AppContainer /></ModelManagementProvider></SettingsProvider>);
  const user = userEvent.setup();
  return async (name: string) => user.click(await screen.findByRole("button", { name }));
}

it.each([false, true])("waits for the first settings read before mounting either destination (completed: %s)", async (completed) => {
  let resolve!: () => void;
  read.mockReturnValue(new Promise((done) => { resolve = () => done({ onboarding_completed: completed }); }));
  if (completed) localStorage.setItem("setup_resume_step", "buy");
  await act(async () => { launch(); });
  expect(read).toHaveBeenCalled();
  expect(home).not.toHaveBeenCalled();
  expect(screen.queryAllByRole("button")).toHaveLength(0);
  expect(commands).not.toContain("get_telemetry_status");
  await act(async () => resolve());
  if (completed) {
    expect(await screen.findByText("Home")).toBeInTheDocument();
    expect(commands).not.toContain("get_telemetry_status");
  } else {
    expect(await screen.findByRole("button", { name: "Finish later" })).toBeEnabled();
    expect(home).not.toHaveBeenCalled();
  }
});

it("keeps resume and offers a session-only exit when Done has no settings to save", async () => {
  localStorage.setItem("setup_resume_step", "buy");
  localStorage.setItem("setup_left_for_later", "1");
  read.mockRejectedValue(new Error("Unavailable"));
  const click = launch();
  await click("Start using Voicetypr");
  expect(commands).not.toContain("record_onboarding_completed");
  expect(savedResumeStep()).toBe("buy");
  expect(screen.getByRole("alert")).toHaveTextContent("couldn’t save that setup is finished");
  await click("Open Voicetypr anyway");
  expect(await screen.findByText("Home")).toBeInTheDocument();
  expect(setupLeftForLater()).toBe("buy");
  expect(notify).not.toHaveBeenCalled();
});

it("opens only for the session when Finish later has no settings to save", async () => {
  read.mockRejectedValue(new Error("Unavailable"));
  const click = launch();
  await click("Finish later");
  expect(await screen.findByText("Home")).toBeInTheDocument();
  expect(setupLeftForLater()).toBe("promise");
  expect(notify).not.toHaveBeenCalled();
  expect(commands).not.toContain("save_settings");
});

it("offers a session exit on a stalled read without exposing Buy or reopening it when settings arrive", async () => {
  vi.useFakeTimers();
  try {
    license.status = "none";
    localStorage.setItem("setup_resume_step", "buy");
    localStorage.setItem("setup_left_for_later", "1");
    let resolve!: () => void;
    read.mockReturnValue(new Promise((done) => { resolve = () => done({ onboarding_completed: false }); }));
    await act(async () => { launch(); });
    expect(screen.queryAllByRole("button")).toHaveLength(0);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    expect(home).not.toHaveBeenCalled();
    expect(screen.queryByText("Buy Voicetypr")).toBeNull();
    expect(commands).not.toContain("get_telemetry_status");
    fireEvent.click(screen.getByRole("button", { name: "Open Voicetypr anyway" }));
    expect(screen.getByText("Home")).toBeInTheDocument();
    await act(async () => resolve());
    expect(screen.getByText("Home")).toBeInTheDocument();
    expect(setupLeftForLater()).toBe("buy");
    expect(commands).not.toContain("save_settings");
    expect(commands).not.toContain("record_onboarding_completed");
    expect(notify).not.toHaveBeenCalled();
    await act(async () => continueSetup());
    expect(screen.getByText("Buy Voicetypr")).toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});
