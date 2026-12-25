import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));
vi.mock("@/components/discovery/PillPreview", () => ({ PillPreview: () => null }));
vi.mock("@/contexts/SettingsContext", () => ({ useSettings: () => ({ settings: { selected_microphone: "" }, refreshSettings: vi.fn() }) }));
vi.mock("@/components/MicrophoneSelection", () => ({ MicrophoneSelection: () => <button type="button">Choose mic</button> }));

import { TryStep } from "./TryStep";

const starts = () =>
  mockInvoke.mock.calls.filter(([command]) => command === "start_onboarding_try").length;

function tryStep(holdToTalk = false, paused = false) {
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
});
