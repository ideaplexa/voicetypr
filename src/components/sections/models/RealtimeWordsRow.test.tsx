import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RealtimeWordsRow } from "./RealtimeWordsRow";

const mocks = vi.hoisted(() => ({
  realtime: {
    streams: true,
    isLoading: false,
    isActivating: false,
    realtimeOn: false,
    setRealtime: vi.fn(),
    refresh: vi.fn(),
  },
}));

vi.mock("./useRealtimeWords", () => ({
  useRealtimeWords: () => mocks.realtime,
}));

describe("RealtimeWordsRow", () => {
  beforeEach(() => {
    mocks.realtime = {
      streams: true,
      isLoading: false,
      isActivating: false,
      realtimeOn: false,
      setRealtime: vi.fn(),
      refresh: vi.fn(),
    };
  });

  it("selects Batch and explains it, then switches to Realtime", async () => {
    render(<RealtimeWordsRow engine="parakeet" modelName="parakeet-v3" />);
    const group = screen.getByRole("group", { name: "Realtime or Batch" });
    expect(within(group).getByRole("button", { name: "Realtime" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    expect(within(group).getByRole("button", { name: "Batch" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(
      screen.getByText("Transcribes after you finish speaking for full-sentence context."),
    ).toBeInTheDocument();

    await userEvent.click(within(group).getByRole("button", { name: "Realtime" }));
    expect(mocks.realtime.setRealtime).toHaveBeenCalledWith(true);
  });

  it("selects Realtime and explains it, then switches to Batch", async () => {
    mocks.realtime.realtimeOn = true;
    render(<RealtimeWordsRow engine="parakeet" modelName="parakeet-v3" />);
    const group = screen.getByRole("group", { name: "Realtime or Batch" });
    expect(within(group).getByRole("button", { name: "Realtime" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(
      screen.getByText("Transcribes while you speak so words appear sooner."),
    ).toBeInTheDocument();

    await userEvent.click(within(group).getByRole("button", { name: "Batch" }));
    expect(mocks.realtime.setRealtime).toHaveBeenCalledWith(false);
  });

  it("shows a calm batch-only note when the model cannot stream", () => {
    mocks.realtime.streams = false;
    const { container } = render(
      <RealtimeWordsRow engine="parakeet" modelName="cohere-transcribe-2-full" />,
    );
    expect(container.querySelector("[data-realtime-cell]")).not.toBeNull();
    expect(screen.getByText("Batch only")).toBeInTheDocument();
    expect(
      screen.getByText("This model transcribes after you finish speaking."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Realtime or Batch" })).not.toBeInTheDocument();
  });

  it("keeps the cell while capabilities load", () => {
    mocks.realtime.isLoading = true;
    const { container } = render(<RealtimeWordsRow engine="parakeet" modelName="parakeet-v3" />);
    expect(container.querySelector("[data-realtime-cell]")).not.toBeNull();
    expect(screen.queryByText("Batch only")).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Realtime or Batch" })).not.toBeInTheDocument();
  });

  it("shows a spinner and disables the control while activating", () => {
    mocks.realtime.isActivating = true;
    render(<RealtimeWordsRow engine="parakeet" modelName="parakeet-v3" />);
    expect(screen.getByRole("button", { name: "Realtime" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Batch" })).toBeDisabled();
    expect(screen.getByRole("status", { name: "Loading" })).toBeInTheDocument();
  });
});
