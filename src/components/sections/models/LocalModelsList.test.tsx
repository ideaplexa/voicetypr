import { RadioGroup } from "@base-ui/react/radio-group";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ModelInfo } from "@/types";
import { LocalModelsList } from "./LocalModelsList";

// Windows rows as get_model_status reports them (sizes from the ONNX manifests).
const v3: ModelInfo = {
  name: "parakeet-tdt-0.6b-v3",
  display_name: "Parakeet V3",
  engine: "parakeet",
  kind: "local",
  runtime: "onnx",
  recommended: true,
  downloaded: false,
  requires_setup: false,
  speed_score: 9,
  accuracy_score: 9,
  size: 948_100_165,
  update_size: null,
  url: "",
  sha256: "",
  supported_languages: Array.from({ length: 25 }, (_, i) => `l${i}`),
};
const ultra: ModelInfo = {
  ...v3,
  name: "parakeet-ultra",
  display_name: "Parakeet Ultra",
  recommended: true,
  accuracy_score: 10,
  size: 948_100_405,
};

function list(
  model: ModelInfo,
  state: { progress?: number; error?: string; verifying?: boolean; nanoMetalPilot?: boolean } = {},
) {
  const onDownload = vi.fn();
  render(
    <RadioGroup value="">
      <LocalModelsList
        models={[[model.name, model]]}
        downloadProgress={state.progress === undefined ? {} : { [model.name]: state.progress }}
        downloadPhases={{}}
        verifyingModels={new Set(state.verifying ? [model.name] : [])}
        downloadErrors={state.error ? { [model.name]: state.error } : {}}
        onDownload={onDownload}
        onDelete={vi.fn()}
        onCancelDownload={vi.fn()}
        onSelect={vi.fn()}
        currentModel={model.name}
        activeRemoteServer={null}
        clearActiveRemote={vi.fn()}
        nanoMetalPilot={state.nanoMetalPilot ?? false}
      />
    </RadioGroup>,
  );
  return onDownload;
}

/** The facts line as read, delivery first. */
const facts = (line: string) => (_: string, element: Element | null) =>
  element?.tagName === "P" && element.textContent === line;

describe("LocalModelsList on Windows ONNX rows", () => {
  it("shows the download size of each export", () => {
    list(v3);
    expect(screen.queryByRole("radio", { name: "Use Parakeet V3" })).not.toBeInTheDocument();
    expect(screen.getByText(facts("Realtime · 25 languages · 948 MB"))).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Download" })).toBeInTheDocument();
    expect(screen.queryByText(/Update available/)).not.toBeInTheDocument();
  });

  it("shows Ultra as its own row at its own size", () => {
    list(ultra);
    expect(screen.getByText("Parakeet Ultra")).toBeInTheDocument();
    expect(screen.getByText(facts("Realtime · 25 languages · 948 MB"))).toBeInTheDocument();
  });

  it("keeps an earlier download in use and offers the update in the row", async () => {
    const onDownload = list({ ...v3, downloaded: true, update_size: 948_100_165 });
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(screen.getByText("Update available: more accurate, 948 MB")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Update" }));
    expect(onDownload).toHaveBeenCalledWith("parakeet-tdt-0.6b-v3");
  });

  it("keeps the installed model selected while the update downloads", () => {
    list({ ...v3, downloaded: true, update_size: 948_100_165 }, { progress: 40 });
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Downloading Parakeet V3" })).toHaveAttribute(
      "aria-valuenow",
      "40",
    );
    expect(screen.getByText("Downloading · 379 of 948 MB")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel Parakeet V3 download" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
  });

  it("shows only the verifying state while the update is checked and installed", () => {
    list({ ...v3, downloaded: true, update_size: 948_100_165 }, { verifying: true });
    expect(screen.getByText("Verifying")).toBeInTheDocument();
    expect(screen.queryByText(/Update available/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
  });

  it("shows why an update failed on a row that is still in use", () => {
    list(
      { ...v3, downloaded: true, update_size: 948_100_165 },
      { error: "Parakeet download stalled. Check your connection and try again." },
    );
    expect(
      screen.getByText("Check your internet connection and try again."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Update" })).toBeInTheDocument();
    expect(screen.getByText("In use")).toBeInTheDocument();
  });

  it("translates a raw download verification failure into calm copy", () => {
    list(v3, { error: "verification_failed" });
    expect(screen.getByText("Couldn’t finish downloading this model. Try again.")).toBeInTheDocument();
    expect(screen.queryByText(/verification_failed|sha256|checksum/i)).not.toBeInTheDocument();
  });

  it("offers nothing once the update is installed", () => {
    list({ ...v3, downloaded: true, update_size: null });
    expect(screen.getByText("In use")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Update" })).not.toBeInTheDocument();
    expect(screen.queryByText(/Update available/)).not.toBeInTheDocument();
  });
});

describe("local delivery labels", () => {
  const whisper: ModelInfo = {
    ...v3,
    name: "large-v3-turbo",
    display_name: "Whisper Large v3 Turbo",
    engine: "whisper",
    runtime: null,
    downloaded: true,
    supported_languages: null,
    size: 874_188_075,
  };
  const macParakeet: ModelInfo = {
    ...v3,
    runtime: "coreml",
    downloaded: true,
  };
  const cohere: ModelInfo = {
    ...v3,
    name: "cohere-transcribe-2-nano-8bit",
    display_name: "Cohere Transcribe 2 Nano",
    runtime: "coreml",
    downloaded: true,
    supported_languages: Array.from({ length: 14 }, (_, i) => `l${i}`),
    size: 887_095_296,
  };

  it("explains the delivery label without picking the model", async () => {
    const onSelect = vi.fn();
    render(
      <RadioGroup value="" onValueChange={onSelect}>
        <LocalModelsList
          models={[[whisper.name, whisper]]}
          downloadPhases={{}}
          verifyingModels={new Set()}
          downloadErrors={{}}
          onDownload={vi.fn()}
          onDelete={vi.fn()}
          onCancelDownload={vi.fn()}
          onSelect={vi.fn()}
          activeRemoteServer={null}
          clearActiveRemote={vi.fn()}
        />
      </RadioGroup>,
    );
    const info = screen.getByRole("button", { name: /^Realtime: Transcribes while you speak/ });
    await userEvent.hover(info);
    expect(
      await screen.findByText("Transcribes while you speak so words appear sooner."),
    ).toBeInTheDocument();
    await userEvent.click(info);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("labels TinyASR packs as realtime", () => {
    list({ ...v3, engine: "tinyasr", name: "tinyasr-en", size: 40_000_000, supported_languages: ["en"] });
    expect(screen.getByText(facts("Realtime · English · 40 MB"))).toBeInTheDocument();
  });

  it("labels Whisper rows as realtime", () => {
    list(whisper);
    expect(screen.getByText(facts("Realtime · 99 languages · 874 MB"))).toBeInTheDocument();
  });

  it("shows an installed f16 Turbo at the size it takes on disk", () => {
    list({ ...whisper, size: 1_624_555_275 });
    expect(screen.getByText(facts("Realtime · 99 languages · 1.6 GB"))).toBeInTheDocument();
  });

  it("offers the 8-bit Turbo swap as a smaller version that frees space", async () => {
    const onDownload = list({
      ...whisper,
      size: 1_624_555_275,
      update_size: 874_188_075,
    });
    expect(
      screen.getByText("Smaller version available (874 MB, frees ~750 MB)"),
    ).toBeInTheDocument();
    expect(screen.queryByText(/more accurate/)).not.toBeInTheDocument();
    const button = screen.getByRole("button", { name: "Switch to 874 MB" });
    await userEvent.click(button);
    expect(onDownload).toHaveBeenCalledWith("large-v3-turbo");
  });

  it("labels native macOS Parakeet rows as realtime", () => {
    list(macParakeet);
    expect(screen.getByText(facts("Realtime · 25 languages · 948 MB"))).toBeInTheDocument();
  });

  it("labels local Cohere Transcribe Nano rows as realtime", () => {
    list(cohere);
    expect(screen.getByText(facts("Realtime · 14 languages · 887 MB"))).toBeInTheDocument();
  });

  it("labels the full-precision Nano row as realtime", () => {
    list({ ...cohere, name: "cohere-transcribe-2-nano-full" });
    expect(screen.getByText(facts("Realtime · 14 languages · 887 MB"))).toBeInTheDocument();
  });

  it("labels a legacy Nano install as Batch", () => {
    list({ ...cohere, update_size: 887_095_296 });
    expect(screen.getByText(facts("Batch · 14 languages · 887 MB"))).toBeInTheDocument();
    expect(screen.queryByText(facts("Realtime · 14 languages · 887 MB"))).not.toBeInTheDocument();
  });

  it("keeps Cohere Nano's smaller newer generation as an accuracy update", () => {
    list({
      ...cohere,
      size: 529_794_507,
      update_size: 509_944_000,
    });
    expect(screen.getByText("Update available: more accurate, 510 MB")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Update" })).toBeInTheDocument();
    expect(screen.queryByText(/Smaller version available/)).not.toBeInTheDocument();
  });

  it("labels Nano as Batch while the Nano Metal pilot serves", () => {
    list(cohere, { nanoMetalPilot: true });
    expect(screen.getByText(facts("Batch · 14 languages · 887 MB"))).toBeInTheDocument();
    expect(screen.queryByText(facts("Realtime · 14 languages · 887 MB"))).not.toBeInTheDocument();
  });

  it("keeps local Cohere Transcribe Full rows as Batch", () => {
    list({ ...cohere, size: 2_262_420_058, name: "cohere-transcribe-2-8bit", display_name: "Cohere Transcribe 2 (8-bit)" });
    expect(screen.getByText(facts("Batch · 14 languages · 2.3 GB"))).toBeInTheDocument();
  });

  it("keeps legacy FP16 Cohere Transcribe Full rows as Batch", () => {
    list({ ...cohere, size: 4_255_175_806, name: "cohere-transcribe-2-full", display_name: "Cohere Transcribe 2 (full)" });
    expect(screen.getByText(facts("Batch · 14 languages · 4.3 GB"))).toBeInTheDocument();
  });
});
