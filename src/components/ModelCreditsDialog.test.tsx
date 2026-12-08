import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ModelCreditsDialog } from "@/components/ModelCreditsDialog";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
beforeEach(() => vi.mocked(invoke).mockReset());

it("credits NVIDIA and Moondream under CC BY 4.0 and says the files are converted", () => {
  render(<ModelCreditsDialog open onClose={() => {}} />);
  expect(screen.getByText("Parakeet V2 and Parakeet V3")).toBeInTheDocument();
  expect(screen.getByText("Parakeet Ultra")).toBeInTheDocument();
  expect(screen.getByText(/by Moondream \(M87 Labs\), based on NVIDIA Parakeet V3/)).toBeInTheDocument();
  const ccLinks = screen.getAllByRole("link", { name: "CC BY 4.0" });
  expect(ccLinks).toHaveLength(3);
  for (const link of ccLinks) expect(link).toHaveAttribute("href", "https://creativecommons.org/licenses/by/4.0/");
  expect(screen.getByText(/downloads converted copies/)).toBeInTheDocument();
});

it("opens a licence in the browser, not inside the app", () => {
  render(<ModelCreditsDialog open onClose={() => {}} />);
  fireEvent.click(screen.getAllByRole("link", { name: "CC BY 4.0" })[0]);
  expect(invoke).toHaveBeenCalledWith("plugin:opener|open_url", {
    url: "https://creativecommons.org/licenses/by/4.0/",
    with: null,
  });
});
