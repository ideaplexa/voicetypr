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
  recommended: false,
  accuracy_score: 10,
  size: 948_100_405,
};

function list(
  model: ModelInfo,
  state: { progress?: number; error?: string; verifying?: boolean } = {},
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
        selectedOptions={<p>Model options</p>}
      />
    </RadioGroup>,
  );
  return onDownload;
}

describe("LocalModelsList on Windows ONNX rows", () => {
  it("shows the download size of each export", () => {
    list(v3);
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).toHaveAttribute(
      "data-disabled",
    );
    expect(screen.getByText("25 languages · 948 MB")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Download" })).toBeInTheDocument();
    expect(screen.queryByText(/Update available/)).not.toBeInTheDocument();
  });

  it("shows Ultra as its own row at its own size", () => {
    list(ultra);
    expect(screen.getByText("Parakeet Ultra")).toBeInTheDocument();
    expect(screen.getByText("25 languages · 948 MB")).toBeInTheDocument();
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
    expect(screen.getByRole("radio", { name: "Use Parakeet V3" })).not.toHaveAttribute(
      "data-disabled",
    );
    expect(screen.getByText("Model options")).toBeInTheDocument();
    expect(screen.getByText(/Downloading 40%/)).toBeInTheDocument();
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
