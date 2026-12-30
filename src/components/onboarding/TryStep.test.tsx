import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
const handlers = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: (event: { payload: unknown }) => void) => {
    handlers.set(name, handler);
    return () => undefined;
  }),
}));
vi.mock("@/components/discovery/PillPreview", () => ({ PillPreview: () => null }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: { selected_microphone: "" }, refreshSettings: vi.fn() }) }));
vi.mock("@/components/MicrophoneSelection", () => ({ MicrophoneSelection: () => <button type="button">Choose mic</button> }));

import { TryStep } from "./TryStep";

const starts = () =>
  mockInvoke.mock.calls.filter(([command]) => command === "start_onboarding_try").length;

function tryStep(holdToTalk = false, paused = false, props: Partial<ComponentProps<typeof TryStep>> = {}) {
  return (
    <TryStep
      paused={paused}
      caps={["Ctrl", "Space"]}
      holdToTalk={holdToTalk}
      engineReady
      download={null}
      microphone="granted"
      clickToTalk
      onAllowMicrophone={async () => true}
      onResult={vi.fn()}
      onSkip={vi.fn()}
      {...props}
    />
  );
}

const renderTry = (holdToTalk = false) => render(tryStep(holdToTalk));

describe("TryStep when a try gives no text", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockInvoke.mockImplementation(async (command: string) => {
      if (command === "get_onboarding_try") return { kind: "tries", left: 9 };
      if (command === "start_onboarding_try") return { id: "00000000000000aa", left: 8 };
      if (command === "stop_onboarding_try") return { heard: "" };
      return undefined;
    });
  });

  it("shows why and starts a fresh try from Try again", async () => {
    renderTry();
    fireEvent.click(await screen.findByRole("button", { name: "Or click here to talk" }));
    await screen.findByRole("heading", { name: "Listening" });
    fireEvent.click(screen.getByRole("button", { name: "Stop and write it down" }));

    expect(await screen.findByRole("heading", { name: "We didn’t hear anything" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(starts()).toBe(2));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("drops the reason while Report a problem pauses the try, and starts nothing then", async () => {
    const view = renderTry();
    fireEvent.click(await screen.findByRole("button", { name: "Or click here to talk" }));
    await screen.findByRole("heading", { name: "Listening" });
    fireEvent.click(screen.getByRole("button", { name: "Stop and write it down" }));
    await screen.findByRole("heading", { name: "We didn’t hear anything" });

    view.rerender(tryStep(false, true));
    expect(screen.queryByRole("heading", { name: "We didn’t hear anything" })).toBeNull();
    const talk = screen.queryByRole("button", { name: "Or click here to talk" });
    if (talk) fireEvent.click(talk);
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("arm_onboarding_try", { armed: false }),
    );
    expect(starts()).toBe(1);

    view.rerender(tryStep(false, false));
    expect(screen.queryByRole("heading", { name: "We didn’t hear anything" })).toBeNull();
  });

  it("lets the keyboard hold the press-and-hold control", async () => {
    renderTry(true);
    const hold = await screen.findByRole("button", { name: "Or press and hold here" });
    fireEvent.keyDown(hold, { key: " " });
    await screen.findByRole("heading", { name: "Listening" });
    fireEvent.keyUp(window, { key: " " });
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("stop_onboarding_try", { id: "00000000000000aa" }),
    );
  });

  it("stops a mouse hold when the pointer is released outside the replaced control", async () => {
    renderTry(true);
    const hold = await screen.findByRole("button", { name: "Or press and hold here" });
    fireEvent.pointerDown(hold);
    await screen.findByRole("heading", { name: "Listening" });
    expect(screen.queryByRole("button", { name: "Or press and hold here" })).toBeNull();

    fireEvent.pointerUp(window);

    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("stop_onboarding_try", { id: "00000000000000aa" }),
    );
  });

  it("stops a mouse hold when the pointer is cancelled outside the replaced control", async () => {
    renderTry(true);
    const hold = await screen.findByRole("button", { name: "Or press and hold here" });
    fireEvent.pointerDown(hold);
    await screen.findByRole("heading", { name: "Listening" });

    fireEvent.pointerCancel(window);

    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("stop_onboarding_try", { id: "00000000000000aa" }),
    );
  });

  it("moves the bars with the user's own voice, never another try's", async () => {
    renderTry();
    fireEvent.click(await screen.findByRole("button", { name: "Or click here to talk" }));
    await screen.findByRole("heading", { name: "Listening" });
    const meter = screen.getByRole("meter", { name: "Microphone input level" });
    expect(meter).toHaveAttribute("aria-valuenow", "0");
    const level = (id: string, value: number) => act(() => handlers.get("onboarding-try-level")?.({ payload: { id, level: value } }));
    level("00000000000000bb", 0.9);
    level("00000000000000aa", 0.6);
    await waitFor(() => expect(meter).toHaveAttribute("aria-valuenow", "60"));
  });

  it("counts seconds as minutes and seconds", async () => {
    vi.useFakeTimers();
    try {
      renderTry();
      await act(async () => {});
      fireEvent.click(screen.getByRole("button", { name: "Or click here to talk" }));
      await act(async () => {});
      act(() => vi.advanceTimersByTime(59_000));
      expect(screen.getByText("0:59")).toBeInTheDocument();
      act(() => vi.advanceTimersByTime(6000));
      expect(screen.getByText("1:05")).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("TryStep says only what is true for this user", () => {
  const result = { heard: "Hello", typed: "Hello", polished: false, words: 1, via: "click" as const };

  it("tells a user without Accessibility to paste, and never claims it pasted", () => {
    render(tryStep(false, false, { result, pasteYourself: true }));
    expect(screen.getByText(/In other apps, press ⌘V to paste/)).toBeInTheDocument();
    expect(screen.queryByText("Pasted")).toBeNull();
  });

  it("offers an English line only to someone who speaks English", async () => {
    const view = render(tryStep(false, false, { language: "hi" }));
    expect(await screen.findByText("Say anything in Hindi")).toBeInTheDocument();
    view.rerender(tryStep(false, false, { language: "en" }));
    expect(screen.getByText(/Let’s meet Friday/)).toBeInTheDocument();
  });

  it("leads to choosing an engine when none is connected", () => {
    const onChooseEngine = vi.fn();
    render(tryStep(false, false, { engineReady: false, onChooseEngine }));
    expect(screen.queryByRole("button", { name: "Try it" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Choose an engine" }));
    expect(onChooseEngine).toHaveBeenCalledTimes(1);
  });
});
