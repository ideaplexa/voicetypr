import { act, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { HomeHero } from "./HomeHero";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({ state: "idle" })),
}));
const tauri = vi.hoisted(() => ({ recording: null as null | ((payload: { state: string }) => void) }));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (_name: string, handler: (payload: { state: string }) => void) => { tauri.recording = handler; },
}));
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("HomeHero", () => {
  it("uses Hold copy with tactile keycaps for push-to-talk", () => {
    render(<HomeHero caps={["⌥", "Space"]} holdToTalk />);
    const heading = screen.getByRole("heading", { name: /Hold.+and speak/ });
    expect(within(heading).getByLabelText("⌥ + Space")).toBeInTheDocument();
    expect(within(heading).getByText("⌥").tagName).toBe("KBD");
    expect(screen.getByText("Let go and your words appear where your cursor is.")).toBeInTheDocument();
  });

  it("uses Press copy for toggle mode", () => {
    render(<HomeHero caps={["Ctrl", "Alt", "Space"]} holdToTalk={false} />);
    expect(screen.getByRole("heading", { name: /Press.+to start and stop/ })).toBeInTheDocument();
    expect(screen.getByText("Press again and your words appear where your cursor is.")).toBeInTheDocument();
  });

  it("names the engine in use while idle, and no recording time", () => {
    render(<HomeHero caps={["⌥", "Space"]} holdToTalk readyLabel="Ready · Parakeet runs on this Mac" />);
    expect(screen.getByText("Ready · Parakeet runs on this Mac")).toBeInTheDocument();
    expect(screen.queryByText(/^\d+:\d\d$/)).not.toBeInTheDocument();
  });

  it("stops its clock while the window is hidden and catches up on return", () => {
    vi.useFakeTimers();
    const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
    render(<HomeHero caps={["⌥", "Space"]} holdToTalk />);
    act(() => tauri.recording?.({ state: "recording" }));
    act(() => vi.advanceTimersByTime(2_000));
    expect(screen.getByLabelText("Recording for 0:02")).toBeInTheDocument();

    hidden.mockReturnValue(true);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(vi.getTimerCount()).toBe(0);
    act(() => vi.advanceTimersByTime(5_000));

    hidden.mockReturnValue(false);
    act(() => document.dispatchEvent(new Event("visibilitychange")));
    expect(screen.getByLabelText("Recording for 0:07")).toBeInTheDocument();
  });
});
