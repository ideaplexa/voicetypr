import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { ShareStatsModal } from "@/components/ShareStatsModal";
import { drawShareCard, toShareCardStats } from "@/components/shareCardRenderer";
import { createUsageFixture } from "@/ui-preview/usageFixture";
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@/components/shareCardRenderer", async (original) => ({
  ...(await original<typeof import("@/components/shareCardRenderer")>()),
  drawShareCard: vi.fn(),
}));
const imageDataUrl = "data:image/png;base64,c3RhdHM=";
const stats = toShareCardStats(createUsageFixture());
beforeEach(() => {
  vi.mocked(drawShareCard).mockResolvedValue(imageDataUrl);
  vi.mocked(invoke).mockResolvedValue(true);
});
async function openModal() {
  render(<ShareStatsModal open onOpenChange={vi.fn()} stats={stats} />);
  await screen.findByRole("img", { name: /Share card showing/ });
}
describe("ShareStatsModal", () => {
  it("copies the rendered PNG through the existing API", async () => {
    await openModal();
    await userEvent.click(screen.getByRole("button", { name: "Copy image" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("copy_image_to_clipboard", { imageDataUrl }),
    );
    expect(await screen.findByRole("button", { name: "Copied" })).toBeInTheDocument();
  });
  it("saves the PNG through the Rust-owned save dialog command", async () => {
    await openModal();
    await userEvent.click(screen.getByRole("button", { name: "Save image…" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("save_image_to_file", {
        imageDataUrl,
        defaultFileName: expect.stringMatching(/^voicetypr-stats-\d+\.png$/),
      }),
    );
  });
  it("handles native save cancellation without falling back to browser download", async () => {
    vi.mocked(invoke).mockImplementation(async (command) =>
      command === "save_image_to_file" ? false : null,
    );
    const click = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => undefined);
    await openModal();
    await userEvent.click(screen.getByRole("button", { name: "Save image…" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("save_image_to_file", expect.anything()),
    );
    expect(click).not.toHaveBeenCalled();
    click.mockRestore();
  });
  it("opens the X intent with numbers only through the opener plugin", async () => {
    await openModal();
    await userEvent.click(screen.getByRole("button", { name: "Post on X" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("plugin:opener|open_url", expect.anything()),
    );
    expect(vi.mocked(invoke).mock.calls.filter(([command]) => command !== "record_observability_event")[0]).toEqual(["copy_image_to_clipboard", { imageDataUrl }]);
    const [command, args] = vi.mocked(invoke).mock.calls.filter(([command]) => command !== "record_observability_event")[1];
    expect(command).toBe("plugin:opener|open_url");
    const url = new URL(String(args && "url" in args ? args.url : ""));
    expect(url.origin + url.pathname).toBe("https://x.com/intent/post");
    expect(url.searchParams.get("text")).toBe(
      `I've dictated ${stats.totalWords.toLocaleString()} words with @voicetypr and skipped ${stats.timeSavedDisplay.replace(" h", "")} h of typing`,
    );
    expect(url.searchParams.get("url")).toBe("https://voicetypr.com");
    expect(args && "with" in args ? args.with : undefined).toBeNull();
  });
  it("offers recovery if the canvas fails", async () => {
    vi.mocked(drawShareCard).mockRejectedValueOnce(new Error("canvas unavailable"));
    render(<ShareStatsModal open onOpenChange={vi.fn()} stats={stats} />);
    await screen.findByRole("alert");
    expect(screen.getByRole("button", { name: "Copy image" })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("img", { name: /Share card showing/ })).toBeInTheDocument();
  });
  it("falls back to a download if the save command fails", async () => {
    vi.mocked(invoke).mockImplementation(async (command) => {
      if (command === "save_image_to_file") throw new Error("no dialog");
      return null;
    });
    const click = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => undefined);
    await openModal();
    await userEvent.click(screen.getByRole("button", { name: "Save image…" }));
    await waitFor(() => expect(click).toHaveBeenCalled());
    click.mockRestore();
  });
});

it("does not open X when copying the image fails", async () => {
  await openModal();
  vi.mocked(invoke).mockImplementation(async (command) => { if (command === "copy_image_to_clipboard") throw new Error("clipboard unavailable"); });
  await userEvent.click(screen.getByRole("button", { name: "Post on X" }));
  expect(invoke).toHaveBeenCalledWith("copy_image_to_clipboard", { imageDataUrl });
  expect(invoke).not.toHaveBeenCalledWith("plugin:opener|open_url", expect.anything());
});
