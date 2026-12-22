import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { HomeHero } from "./HomeHero";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({ state: "idle" })),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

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
});
