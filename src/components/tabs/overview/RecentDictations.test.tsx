import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { TranscriptionHistory } from "@/types";
import { takeHistoryInspection } from "@/lib/history-inspection";
import { RecentDictations } from "./RecentDictations";

vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

const item: TranscriptionHistory = {
  id: "dictation-1",
  text: "Please review the pricing page copy before lunch.",
  timestamp: new Date(Date.now() - 18 * 60_000),
  model: "parakeet-tdt-0.6b-v3",
  status: "completed",
  writing: {
    source: "desktop_recording",
    engine: "parakeet",
    audio_duration_ms: 14_000,
    ai_applied: true,
    context_hint: { app_name: "Zed" },
  },
};

beforeEach(() => {
  takeHistoryInspection();
});

describe("RecentDictations", () => {
  it("shows app, relative time, polish, facts and the transcript preview", () => {
    render(<RecentDictations history={[item]} totalCount={8} isLoading={false} shortcutCaps={["⌥", "Space"]} onOpenHistory={vi.fn()} />);
    const section = screen.getByRole("region", { name: "Recent dictations" });
    expect(within(section).getByText("Zed")).toBeInTheDocument();
    expect(within(section).getByText("18m ago")).toBeInTheDocument();
    expect(within(section).getByText("Polished")).toBeInTheDocument();
    expect(within(section).getByText("14s · 8 words")).toBeInTheDocument();
    expect(within(section).getByText(item.text)).toBeInTheDocument();
    expect(document.querySelector('[data-brand="app-generic-app"]')).toBeInTheDocument();
  });

  it("copies a dictation and opens the same row for inspection in History", async () => {
    const openHistory = vi.fn();
    const user = userEvent.setup();
    render(<RecentDictations history={[item]} totalCount={1} isLoading={false} shortcutCaps={["⌥", "Space"]} onOpenHistory={openHistory} />);
    const writeText = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    await user.click(screen.getByRole("button", { name: "Copy dictation from Zed" }));
    expect(writeText).toHaveBeenCalledWith(item.text);
    expect(await screen.findByRole("button", { name: "Copied dictation from Zed" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Open dictation from Zed in History" }));
    expect(openHistory).toHaveBeenCalledOnce();
    expect(takeHistoryInspection()).toBe(item.id);
  });

  it("offers no copy for a take cleared by voice edits, and still opens it", async () => {
    const openHistory = vi.fn();
    const user = userEvent.setup();
    const cleared = { ...item, text: "", writing: { ...item.writing, pre_edit_text: "draft scratch that" } };
    render(<RecentDictations history={[cleared]} totalCount={1} isLoading={false} shortcutCaps={["⌥", "Space"]} onOpenHistory={openHistory} />);
    expect(screen.queryByRole("button", { name: /copy/i })).not.toBeInTheDocument();
    expect(screen.getByText("14s")).toBeInTheDocument();
    expect(screen.queryByText(/words/)).not.toBeInTheDocument();
    await user.click(screen.getByText("Cleared by voice edit"));
    expect(openHistory).toHaveBeenCalledOnce();
    expect(takeHistoryInspection()).toBe(cleared.id);
  });

  it("uses shortcut keycaps in its empty state", () => {
    render(<RecentDictations history={[]} totalCount={0} isLoading={false} shortcutCaps={["⌥", "Space"]} />);
    expect(screen.getByText("No dictations yet")).toBeInTheDocument();
    expect(screen.getByLabelText("⌥ + Space")).toBeInTheDocument();
  });
});
