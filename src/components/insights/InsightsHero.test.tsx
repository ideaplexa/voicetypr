import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { InsightsHero } from "./InsightsHero";

function overview(current: number, best: number) {
  return {
    words: 120,
    dictations: 2,
    audioMs: 120_000,
    savedMinutes: 1,
    pace: 60,
    average: 60,
    current,
    best,
  };
}

describe("InsightsHero", () => {
  it("singularizes a one-day current and best streak", () => {
    render(<InsightsHero overview={overview(1, 1)} />);

    expect(screen.getByText("day")).toBeInTheDocument();
    expect(screen.getByText("Best: 1 day")).toBeInTheDocument();
    expect(screen.queryByText("Best: 1 days")).not.toBeInTheDocument();
  });

  it("pluralizes multi-day current and best streaks", () => {
    render(<InsightsHero overview={overview(2, 3)} />);

    expect(screen.getByText("days")).toBeInTheDocument();
    expect(screen.getByText("Best: 3 days")).toBeInTheDocument();
  });
});
