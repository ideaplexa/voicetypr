import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { LocalLightSetting } from "@/components/polish/LocalLightSetting";
import type { LocalLightStatus } from "@/types";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() } }));

const baseStatus: LocalLightStatus = {
  supported: true,
  platform: "windows_x64",
  enabled: false,
  published: false,
  state: { state: "unavailable" },
  download_size: 201_000_000,
  model_size: 184_283_780,
  installed_size: 0,
};

function mockInvoke(status: LocalLightStatus) {
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === "get_local_light_status") return status;
    if (command === "set_local_light_enabled") return { ...status, enabled: true };
    if (command === "download_local_light_model")
      return { ...status, state: { state: "ready" }, installed_size: status.download_size };
    if (command === "delete_local_light_model")
      return { ...status, state: { state: "not_installed" }, installed_size: 0 };
    return undefined;
  });
}

describe("LocalLightSetting", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("renders nothing when unpublished and unavailable, but still reports status", async () => {
    mockInvoke(baseStatus);
    const onStatusChange = vi.fn();
    const { container } = render(<LocalLightSetting onStatusChange={onStatusChange} />);

    await waitFor(() => expect(onStatusChange).toHaveBeenCalledWith(baseStatus));
    await waitFor(() => expect(container.firstChild).toBeNull());
    expect(screen.queryByText(/Hugging Face/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Download/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Use Local Light" })).not.toBeInTheDocument();
  });

  it("keeps a manual unpublished install visible without distribution jargon", async () => {
    const manualStatus: LocalLightStatus = {
      ...baseStatus,
      state: { state: "ready" },
      installed_size: baseStatus.download_size,
    };
    mockInvoke(manualStatus);
    const { container } = render(<LocalLightSetting />);

    expect(await screen.findByText("On-device cleanup · 184 MB")).toBeInTheDocument();
    expect(screen.getByText("Runs privately on this computer.")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Use Local Light" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Delete/ })).toBeInTheDocument();
    expect(container.textContent).not.toMatch(/Hugging Face|tagger|SHA-256/);
  });

  it("renders nothing on an unsupported platform", async () => {
    const unsupportedStatus: LocalLightStatus = {
      ...baseStatus,
      supported: false,
      platform: null,
      state: { state: "unsupported" },
    };
    mockInvoke(unsupportedStatus);
    const onStatusChange = vi.fn();
    const { container } = render(<LocalLightSetting onStatusChange={onStatusChange} />);

    await waitFor(() => expect(onStatusChange).toHaveBeenCalledWith(unsupportedStatus));
    expect(container.firstChild).toBeNull();
    expect(screen.queryByRole("switch", { name: "Use Local Light" })).not.toBeInTheDocument();
  });

  it("toggles the backend-owned setting", async () => {
    mockInvoke({
      ...baseStatus,
      state: { state: "ready" },
      published: true,
      installed_size: baseStatus.download_size,
    });
    const user = userEvent.setup();
    render(<LocalLightSetting />);

    await user.click(await screen.findByRole("switch", { name: "Use Local Light" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("set_local_light_enabled", { enabled: true }),
    );
  });

  it("downloads, repairs, and deletes through the dedicated commands", async () => {
    mockInvoke({ ...baseStatus, published: true, state: { state: "not_installed" } });
    const user = userEvent.setup();
    render(<LocalLightSetting />);

    await user.click(await screen.findByRole("button", { name: /Download/ }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("download_local_light_model"));
    expect(await screen.findByText("Ready")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /Delete/ }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("delete_local_light_model"));
    expect(await screen.findByText("Not installed")).toBeInTheDocument();
  });


  it("does not call a repair-needed install verified", async () => {
    mockInvoke({
      ...baseStatus,
      published: true,
      state: { state: "needs_repair" },
      installed_size: baseStatus.download_size,
    });
    render(<LocalLightSetting />);

    expect(await screen.findByText("Needs repair")).toBeInTheDocument();
    expect(
      screen.getByText("Some files are missing or damaged. Repair or delete them before use."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Runs privately on this computer.")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Repair/ })).toBeEnabled();
  });

  it("shows download progress with a cancel action", async () => {
    mockInvoke({
      ...baseStatus,
      published: true,
      state: { state: "downloading", received: 92_141_890, total: 201_000_000 },
    });
    render(<LocalLightSetting />);

    expect(await screen.findByText("Downloading")).toBeInTheDocument();
    expect(screen.getByText(/46% of 201 MB/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Cancel/ })).toBeInTheDocument();
  });
  it("shows a recoverable error instead of checking forever when the initial status load fails", async () => {
    vi.mocked(invoke).mockRejectedValue(new Error("backend unavailable"));
    render(<LocalLightSetting />);

    expect(await screen.findByText("Local Light status could not be loaded.")).toBeInTheDocument();
    expect(screen.queryByText(/Checking Local Light/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
  });

  it("is honest when repair is needed but no download is published", async () => {
    mockInvoke({
      ...baseStatus,
      state: { state: "needs_repair" },
      installed_size: baseStatus.download_size,
    });
    render(<LocalLightSetting />);

    expect(await screen.findByText("Needs repair")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Some files are missing or damaged. Delete them before installing Local Light again.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Repair/ })).toBeDisabled();
  });

  it("refreshes backend status after a failed model command", async () => {
    let status: LocalLightStatus = {
      ...baseStatus,
      published: true,
      state: { state: "needs_repair" },
      installed_size: baseStatus.download_size,
    };
    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "get_local_light_status") return status;
      if (command === "download_local_light_model") {
        status = { ...status, state: { state: "failed" } };
        throw new Error("install failed");
      }
      return undefined;
    });
    const user = userEvent.setup();
    render(<LocalLightSetting />);

    await user.click(await screen.findByRole("button", { name: /Repair/ }));

    expect(await screen.findByText("Failed")).toBeInTheDocument();
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "get_local_light_status"),
    ).toHaveLength(2);
  });

});
