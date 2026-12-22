import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { RecentRecordingDetail } from "../RecentRecordingDetail";
import type { TranscriptionHistory } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

function item(writing: TranscriptionHistory["writing"]): TranscriptionHistory {
  return {
    id: "fallback-1",
    text: "Deterministic transcript",
    timestamp: new Date("2024-01-01T00:00:00Z"),
    model: "base.en",
    writing,
  };
}

function renderDetail(historyItem: TranscriptionHistory) {
  return render(
    <RecentRecordingDetail
      item={historyItem}
      verified={false}
      checked={false}
      reTranscribing={false}
      onReTranscribe={vi.fn()}
      onShowInFolder={vi.fn()}
      onDelete={vi.fn()}
      onClose={vi.fn()}
    />,
  );
}

describe("Polish fallback history transparency", () => {
  it("explains a guard fallback with the attempted provider", () => {
    renderDetail(
      item({
        ai_applied: false,
        ai_provider: "fx",
        polish_fallback_reason: "changed_content",
      }),
    );

    expect(
      screen.getByText("Polish skipped (fx) · Kept your words: Polish changed what you said"),
    ).toBeInTheDocument();
  });

  it("explains agent CLI sign-in failure with a friendly provider name", () => {
    renderDetail(
      item({
        ai_applied: false,
        ai_provider: "agy",
        polish_fallback_reason: "cli_auth_required",
      }),
    );

    expect(screen.getByText("Polish failed (Antigravity) · Sign in required")).toBeInTheDocument();
  });

  it("keeps old rows and successful Polish rows quiet", () => {
    const { unmount } = renderDetail(item({ ai_applied: false }));
    expect(screen.queryByText(/Polish skipped|Polish failed/)).not.toBeInTheDocument();
    unmount();

    renderDetail(
      item({
        ai_applied: true,
        polish_fallback_reason: "changed_content",
      }),
    );
    expect(screen.queryByText(/Polish skipped|Polish failed/)).not.toBeInTheDocument();
  });
});
