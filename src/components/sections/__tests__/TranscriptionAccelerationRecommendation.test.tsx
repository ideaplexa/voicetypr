import { fireEvent, render, screen, waitFor, act } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { toast } from "sonner";

const invokeMock = vi.hoisted(() => vi.fn());
const platformMock = vi.hoisted(() => ({ isWindows: true, isMacOS: false }));

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@/lib/platform", () => platformMock);
vi.mock("@/contexts/ModelManagementContext", () => ({
  useOptionalModelManagementContext: () => ({
    models: { "base.en": { gpu_controls_available: true } },
  }),
}));
vi.mock("@/components/ui/select", () => ({
  Select: ({
    children,
    onValueChange,
  }: {
    children: React.ReactNode;
    onValueChange?: (value: string) => void;
  }) => (
    <div
      data-testid="select"
      onClick={(event) => {
        const value = (event.target as HTMLElement).getAttribute("data-value");
        if (value) onValueChange?.(value);
      }}
    >
      {children}
    </div>
  ),
  SelectTrigger: ({ children }: { children: React.ReactNode }) => <button type="button">{children}</button>,
  SelectContent: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  SelectItem: ({ children, value }: { children: React.ReactNode; value: string }) => (
    <div data-testid={`select-item-${value}`} data-value={value}>{children}</div>
  ),
  SelectValue: () => <span />,
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() } }));

import { SettingsProvider, useSettings } from "@/contexts/SettingsContext";
import { TranscriptionPerformanceCard } from "@/components/sections/recording/TranscriptionPerformanceCard";
import { useLanguageRecommendations } from "@/components/sections/models/useLanguageRecommendations";
import type { AppSettings } from "@/types";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve;
    reject = promiseReject;
  });
  return { promise, resolve, reject };
}

function Harness() {
  const { settings } = useSettings();
  const { recommendation } = useLanguageRecommendations(settings, ["en"]);
  return (
    <>
      <TranscriptionPerformanceCard />
      <div data-testid="recommendation">{recommendation?.label ?? "none"}</div>
    </>
  );
}

beforeEach(() => {
  invokeMock.mockReset();
});

it("requests the GPU recommendation only after the acceleration save has persisted", async () => {
  let persisted: AppSettings = {
    hotkey: "CommandOrControl+Shift+Space",
    current_model: "base.en",
    current_model_engine: "whisper",
    speech_language: "en",
    theme: "system",
    spoken_languages: ["en"],
    transcription_acceleration: "auto",
  };
  const save = deferred<void>();
  const events: string[] = [];
  invokeMock.mockImplementation((command: string, args?: { settings?: Partial<AppSettings> }) => {
    if (command === "get_settings") return Promise.resolve(persisted);
    if (command === "save_settings") {
      events.push("save:start");
      return save.promise.then(() => {
        persisted = { ...persisted, ...args?.settings };
        events.push("save:finish");
      });
    }
    if (command === "get_model_recommendation") {
      const acceleration = persisted.transcription_acceleration ?? "auto";
      events.push(`recommend:${acceleration}`);
      return Promise.resolve({ engine: "whisper", model: "base.en", label: `${acceleration}-rec` });
    }
    return Promise.resolve(undefined);
  });

  render(
    <SettingsProvider>
      <Harness />
    </SettingsProvider>,
  );
  expect(await screen.findByText("auto-rec")).toBeInTheDocument();

  fireEvent.click(await screen.findByTestId("select-item-gpu"));
  expect(screen.getByText("Always use the GPU")).toBeInTheDocument();
  await waitFor(() => expect(events).toContain("save:start"));
  expect(events).not.toContain("recommend:gpu");

  await act(async () => {
    save.resolve(undefined);
    await save.promise;
  });

  await waitFor(() => expect(events).toContain("recommend:gpu"));
  expect(events.indexOf("recommend:gpu")).toBeGreaterThan(events.indexOf("save:finish"));
  expect(await screen.findByText("gpu-rec")).toBeInTheDocument();
});

it("shows an error and the saved choice again when the acceleration save fails", async () => {
  const persisted: AppSettings = {
    hotkey: "CommandOrControl+Shift+Space",
    current_model: "base.en",
    current_model_engine: "whisper",
    speech_language: "en",
    theme: "system",
    transcription_acceleration: "auto",
  };
  invokeMock.mockImplementation(async (command: string) => {
    if (command === "get_settings") return persisted;
    if (command === "save_settings") throw new Error("disk full");
    return undefined;
  });
  render(
    <SettingsProvider>
      <TranscriptionPerformanceCard />
    </SettingsProvider>,
  );

  fireEvent.click(await screen.findByTestId("select-item-gpu"));

  await waitFor(() =>
    expect(toast.error).toHaveBeenCalledWith("Failed to change acceleration", {
      description: "disk full",
    }),
  );
  expect(screen.getByText("Use GPU when available, fall back to CPU (recommended)")).toBeInTheDocument();
  expect(toast.success).not.toHaveBeenCalled();
});
