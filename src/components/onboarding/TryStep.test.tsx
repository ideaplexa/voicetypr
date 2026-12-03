import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockInvoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => mockInvoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));
vi.mock("@/components/discovery/PillPreview", () => ({ PillPreview: () => null }));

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
    await screen.findByText("Listening…");
    fireEvent.click(screen.getByRole("button", { name: "Or click here to talk" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("didn’t hear any words");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(starts()).toBe(2));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("drops the reason while Report a problem pauses the try, and starts nothing then", async () => {
    const view = renderTry();
    fireEvent.click(await screen.findByRole("button", { name: "Or click here to talk" }));
    await screen.findByText("Listening…");
    fireEvent.click(screen.getByRole("button", { name: "Or click here to talk" }));
    await screen.findByRole("alert");

    view.rerender(tryStep(false, true));
    expect(screen.queryByRole("alert")).toBeNull();
    const talk = screen.queryByRole("button", { name: "Or click here to talk" });
    if (talk) fireEvent.click(talk);
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("arm_onboarding_try", { armed: false }),
    );
    expect(starts()).toBe(1);

    view.rerender(tryStep(false, false));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("lets the keyboard hold the press-and-hold control", async () => {
    renderTry(true);
    const hold = await screen.findByRole("button", { name: "Or press and hold here" });
    fireEvent.keyDown(hold, { key: " " });
    await screen.findByText("Listening…");
    fireEvent.keyUp(hold, { key: " " });
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("stop_onboarding_try", { id: "00000000000000aa" }),
    );
  });
});
