import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { RecentRecordingsHeader } from "@/components/sections/RecentRecordingsHeader";

it("keeps export and clear actions in the overflow menu", async () => {
  const onExportText = vi.fn();
  const onClearAll = vi.fn();
  render(
    <RecentRecordingsHeader
      historyLength={2}
      onExport={vi.fn()}
      onExportText={onExportText}
      onClearAll={onClearAll}
    />,
  );
  expect(screen.queryByRole("button", { name: "Clear all" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Export" })).not.toBeInTheDocument();
  await userEvent.click(screen.getByRole("button", { name: "History actions" }));
  await userEvent.click(await screen.findByRole("menuitem", { name: "Export" }));
  await userEvent.click(await screen.findByRole("menuitem", { name: "Plain text (.txt)" }));
  expect(onExportText).toHaveBeenCalledWith("txt");
  await userEvent.click(screen.getByRole("button", { name: "History actions" }));
  await userEvent.click(await screen.findByRole("menuitem", { name: "Clear all" }));
  expect(onClearAll).toHaveBeenCalledOnce();
});

it.each([
  ["push_to_talk", "Hold ⌥Space"],
  ["toggle", "Press ⌥Space"],
  ["hybrid", "Tap or hold ⌥Space"],
] as const)("names the primary shortcut with the %s verb", (mode, lead) => {
  render(
    <RecentRecordingsHeader
      historyLength={1204}
      shortcut={{ mode, keys: "⌥Space" }}
      onExport={vi.fn()}
      onExportText={vi.fn()}
      onClearAll={vi.fn()}
    />,
  );
  expect(screen.getByText(new RegExp(`^${lead} in any app · 1,204 dictations, stored only on this`))).toBeInTheDocument();
});

it("leaves the shortcut out until it is known", () => {
  render(<RecentRecordingsHeader historyLength={1} onExport={vi.fn()} onExportText={vi.fn()} onClearAll={vi.fn()} />);
  expect(screen.getByText(/^1 dictation, stored only on this/)).toBeInTheDocument();
});
