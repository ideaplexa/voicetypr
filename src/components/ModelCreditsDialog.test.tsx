import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ModelCreditsDialog } from "@/components/ModelCreditsDialog";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
beforeEach(() => vi.mocked(invoke).mockReset());

it("credits each model's maker, source and license, and says which files are converted", () => {
  render(<ModelCreditsDialog open onClose={() => {}} />);
  expect(screen.getByText(/by Moondream \(M87 Labs\), based on NVIDIA Parakeet V3/)).toBeInTheDocument();
  for (const model of ["Parakeet V3", "Parakeet V2", "Parakeet Ultra"]) {
    expect(screen.getByRole("link", { name: `${model} license, CC BY 4.0` })).toHaveAttribute(
      "href",
      "https://creativecommons.org/licenses/by/4.0/",
    );
  }
  expect(screen.getByRole("link", { name: "Parakeet V2 source" })).toHaveAttribute(
    "href",
    "https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2",
  );
  expect(
    screen.getByRole("link", { name: "Parakeet Unified (English) license, NVIDIA Open Model License" }),
  ).toBeInTheDocument();
  for (const model of ["Cohere Transcribe 2", "Cohere Transcribe 2 Nano"]) {
    expect(screen.getByRole("link", { name: `${model} license, Apache 2.0` })).toHaveAttribute(
      "href",
      "https://www.apache.org/licenses/LICENSE-2.0",
    );
  }
  expect(screen.getByRole("link", { name: "Cohere Transcribe 2 source" })).toHaveAttribute(
    "href",
    "https://huggingface.co/CohereLabs/cohere-transcribe-2.0",
  );
  const changes = screen.getByText(/converted copies of the Parakeet, Nemotron and Cohere Transcribe 2 models/);
  expect(changes).toHaveTextContent(/FluidInference provides .*Cohere Transcribe 2 Nano/);
  expect(changes).toHaveTextContent(/IdeaPlexa quantized and published .*ideaplexa\/cohere-transcribe-2\.0-coreml-voicetypr/);
});

it("opens a licence in the browser, not inside the app", () => {
  render(<ModelCreditsDialog open onClose={() => {}} />);
  fireEvent.click(screen.getByRole("link", { name: "Parakeet Ultra license, CC BY 4.0" }));
  expect(invoke).toHaveBeenCalledWith("plugin:opener|open_url", {
    url: "https://creativecommons.org/licenses/by/4.0/",
    with: null,
  });
});
