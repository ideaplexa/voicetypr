import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { type as osType } from "@tauri-apps/plugin-os";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import App from "@/App";
import { createFixtures } from "@/ui-preview/fixtures";

vi.mock("@/lib/platform", () => ({
  get isMacOS() { return osType() === "macos"; },
  get isWindows() { return osType() === "windows"; },
  isLinux: false,
}));

const title = "Help improve Voicetypr";
const share = "Share anonymous crash reports and usage numbers";
const available = {
  whisper_available: true, parakeet_available: false, cloud_selected: false,
  cloud_ready: false, remote_selected: false, remote_available: false,
};
const unavailable = { ...available, whisper_available: false };
const offered = { enabled: true, available: true, consent_required: true };

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

beforeAll(async () => {
  await import("@/components/onboarding/OnboardingDesktop");
});

beforeEach(() => {
  localStorage.clear();
  vi.mocked(osType).mockReturnValue("macos");
});

async function launch(
  completed: boolean | null | Promise<boolean>,
  status: typeof offered | Promise<typeof offered> = offered,
  platform: "macos" | "windows" = "macos",
) {
  vi.mocked(osType).mockReturnValue(platform);
  const fixtures = createFixtures({ platform, theme: "light", empty: true });
  const settings = { onboarding_completed: completed };
  const availability = deferred<typeof available>();
  const commands: string[] = [];
  const writes: unknown[] = [];
  mockIPC((command, args) => {
    commands.push(command);
    if (command === "get_settings") {
      if (settings.onboarding_completed === null) throw new Error("Unavailable");
      return Promise.resolve(settings.onboarding_completed).then((value) => ({
        ...fixtures.get_settings as object, onboarding_completed: value,
      }));
    }
    if (command === "get_recognition_availability_snapshot") return availability.promise;
    if (command === "get_telemetry_status") return status;
    if (command === "set_telemetry_consent") writes.push(args);
    if (command === "save_settings") throw new Error("Unavailable");
    return fixtures[command] ?? null;
  });
  await act(async () => { render(<App />); });
  const settingsPending = completed instanceof Promise;
  if (vi.isFakeTimers()) {
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    if (!settingsPending) expect(commands).toContain("get_recognition_availability_snapshot");
  } else if (!settingsPending) {
    await waitFor(() => expect(commands).toContain("get_recognition_availability_snapshot"));
  }
  expect(commands).toContain("get_settings");
  return { availability, commands, settings, writes };
}

it.each(["macos", "windows"] as const)("never offers sharing before Welcome on %s after settings fail", async (platform) => {
  const { availability, commands, writes } = await launch(null, offered, platform);
  expect(screen.queryByText(title)).toBeNull();
  expect(commands).not.toContain("get_telemetry_status");
  await act(async () => availability.resolve(available));
  expect(screen.queryByText(title)).toBeNull();
  expect(commands).not.toContain("get_telemetry_status");
  await act(async () => emit("recognition-availability", unavailable));
  expect(await screen.findByRole("button", { name: "Finish later" })).toBeEnabled();
  expect(screen.queryByText(title)).toBeNull();
  expect(writes).toEqual([]);
});

it("lets returning users explicitly consent without waiting for models", async () => {
  const { writes } = await launch(true);
  const control = await screen.findByRole("switch", { name: share });
  expect(control).not.toBeChecked();
  expect(writes).toEqual([]);
  fireEvent.click(control);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  await waitFor(() => expect(writes).toEqual([{ enabled: true }]));
});

it("opens a stalled loader for this session without treating it as completed setup", async () => {
  vi.useFakeTimers();
  try {
    const pending = deferred<boolean>();
    const { availability, commands, writes } = await launch(pending.promise);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    fireEvent.click(screen.getByRole("button", { name: "Open Voicetypr anyway" }));
    await act(async () => {
      pending.reject(new Error("Unavailable"));
      availability.resolve(available);
    });
    expect(screen.queryByRole("button", { name: "Open Voicetypr anyway" })).toBeNull();
    expect(screen.queryByText(title)).toBeNull();
    expect(commands).not.toContain("get_telemetry_status");
    expect(writes).toEqual([]);
  } finally {
    vi.useRealTimers();
  }
});

it.each([
  { bypass: false, completed: false },
  { bypass: true, completed: false },
  { bypass: true, completed: true },
])("ignores a stale setup read after a refresh ($bypass, $completed)", async ({ bypass, completed }) => {
  vi.useFakeTimers();
  try {
    const initial = deferred<boolean>();
    const { settings, commands, writes } = await launch(initial.promise);
    if (bypass) {
      await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
      fireEvent.click(screen.getByRole("button", { name: "Open Voicetypr anyway" }));
    }
    settings.onboarding_completed = completed;
    await act(async () => emit("settings-changed"));
    expect(commands.filter((name) => name === "get_settings")).toHaveLength(2);
    const reads = commands.filter((name) => name === "get_telemetry_status").length;
    await act(async () => initial.resolve(!completed));
    expect(Boolean(screen.queryByText(title))).toBe(completed);
    expect(Boolean(screen.queryByRole("button", { name: "Finish later" }))).toBe(!bypass);
    expect(commands.filter((name) => name === "get_telemetry_status")).toHaveLength(reads);
    expect(writes).toEqual([]);
  } finally {
    vi.useRealTimers();
  }
});

it("accepts a recovered settings read but discards a stale Home status after reset", async () => {
  const pending = deferred<typeof offered>();
  const { settings, commands, writes } = await launch(null, pending.promise);
  expect(commands).not.toContain("get_telemetry_status");
  settings.onboarding_completed = true;
  await act(async () => emit("settings-changed"));
  await waitFor(() => expect(commands).toContain("get_telemetry_status"));
  settings.onboarding_completed = false;
  await act(async () => emit("settings-changed"));
  expect(await screen.findByRole("button", { name: "Finish later" })).toBeEnabled();
  await act(async () => pending.resolve(offered));
  expect(screen.queryByText(title)).toBeNull();
  expect(writes).toEqual([]);
});

it("permits an unchecked retry after an explicit session-only exit", async () => {
  const { writes } = await launch(false, { ...offered, enabled: false });
  fireEvent.click(await screen.findByRole("button", { name: "Finish later" }));
  expect(await screen.findByRole("switch", { name: share })).not.toBeChecked();
  expect(writes).toEqual([]);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  await waitFor(() => expect(writes).toEqual([{ enabled: false }]));
});
