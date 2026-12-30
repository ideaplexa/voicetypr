import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecentRecordingDetail } from "../RecentRecordingDetail";
import { RecentRecordingsListItem } from "../RecentRecordingsListItem";
import type { TranscriptionHistory, TranscriptionWritingMeta } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const writeText = vi.fn(async () => undefined);

const take = (text: string, writing: TranscriptionWritingMeta): TranscriptionHistory => ({
  id: "2026-01-01T00:00:00Z",
  text,
  timestamp: new Date("2026-01-01T00:00:00Z"),
  model: "base.en",
  writing,
});

const renderDetail = (item: TranscriptionHistory) =>
  render(
    <RecentRecordingDetail
      item={item}
      verified={false}
      checked
      reTranscribing={false}
      onReTranscribe={vi.fn()}
      onShowInFolder={vi.fn()}
      onDelete={vi.fn()}
      onClose={vi.fn()}
    />,
  );

describe("History recovery after voice edits", () => {
  beforeEach(() => {
    writeText.mockClear();
  });

  it("offers the pre-edit words without calling the take polished", () => {
    renderDetail(take("send it to Sam", { pre_edit_text: "send it to Alex scratch that send it to Sam" }));

    const recovery = screen.getByRole("region", { name: "Before voice edits" });
    expect(within(recovery).getByText("send it to Alex scratch that send it to Sam")).toBeInTheDocument();
    expect(screen.queryByText(/polish/i)).not.toBeInTheDocument();
  });

  it("keeps the Polish original for a polished take", () => {
    renderDetail(take("Send it to Sam.", { ai_applied: true, original_text: "um send it to sam" }));

    expect(screen.getByRole("region", { name: "Before polish" })).toHaveTextContent("um send it to sam");
    expect(screen.getByRole("button", { name: "Copy original transcript" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Before voice edits" })).not.toBeInTheDocument();
  });

  it("shows a placeholder and recovers a fully scratched take", async () => {
    const item = take("", { pre_edit_text: "draft to Alex scratch that" });
    const list = render(
      <RecentRecordingsListItem item={item} selected={false} hasDraft={false} onSelect={vi.fn()} onKeyDown={vi.fn()} />,
    );
    expect(list.getByText("Cleared by voice edit")).toBeInTheDocument();
    list.unmount();

    const user = userEvent.setup();
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderDetail(item);

    expect(screen.getByText("Cleared by voice edit")).toBeInTheDocument();
    // Nothing to copy from the empty result, so it must not wipe the clipboard.
    expect(screen.queryByRole("button", { name: "Copy" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Copy text before voice edits" }));
    expect(writeText).toHaveBeenCalledWith("draft to Alex scratch that");
  });
});
