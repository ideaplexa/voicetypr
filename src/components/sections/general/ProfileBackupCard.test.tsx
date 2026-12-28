import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { ProfileBackupCard } from "./ProfileBackupCard";

const mocks = vi.hoisted(() => ({
  refreshSettings: vi.fn().mockResolvedValue(undefined),
  reloadWritingSettings: vi.fn().mockResolvedValue(true),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("sonner", () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
  },
}));
vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({ refreshSettings: mocks.refreshSettings }),
}));
vi.mock("@/state/writingSettings", () => ({
  useWritingSettings: (selector: (state: { reload: typeof mocks.reloadWritingSettings }) => unknown) =>
    selector({ reload: mocks.reloadWritingSettings }),
}));

const preview = {
  schema_version: 1,
  exported_by_version: "2.1.0",
  exported_at_utc: "2026-01-01T00:00:00Z",
  custom_word_count: 3,
  replacement_count: 2,
  snippet_count: 4,
  app_rule_count: 1,
  dictionary_pack_count: 2,
  hotkey: "Control+Shift+Space",
  hotkey_changed: true,
  engine: "whisper",
  warnings: ["The profile's Polish preset is not recognized and was ignored."],
};

const importResult = {
  mode: "replace",
  custom_word_count: 3,
  replacement_count: 2,
  snippet_count: 4,
  app_rule_count: 1,
  dictionary_pack_count: 2,
  hotkey_changed: true,
  warnings: [],
};

describe("ProfileBackupCard", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.refreshSettings.mockResolvedValue(undefined);
    mocks.reloadWritingSettings.mockResolvedValue(true);
  });

  it("exports a profile through the user-chosen path and confirms exclusions", async () => {
    vi.mocked(invoke).mockResolvedValue(true);

    render(<ProfileBackupCard />);
    await userEvent.click(screen.getByRole("button", { name: "Export profile" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("save_profile_file"),
    );
    expect(toast.success).toHaveBeenCalledWith(
      "Profile exported",
      expect.objectContaining({
        description: expect.stringContaining("API keys, passwords, history"),
      }),
    );
  });

  it("inspects a picked profile and shows counts, warnings, and both import modes", async () => {
    const rawJson = JSON.stringify({ schema_version: 1 });
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "open_profile_file") return Promise.resolve(rawJson);
      if (command === "inspect_profile_json") return Promise.resolve(preview);
      return Promise.resolve(undefined);
    });

    render(<ProfileBackupCard pane />);
    await userEvent.click(screen.getByRole("button", { name: "Import profile" }));

    const dialog = await screen.findByRole("dialog");
    expect(invoke).toHaveBeenCalledWith("inspect_profile_json", { rawJson });
    expect(within(dialog).getByText(/3 words · 2 replacements · 4 snippets/)).toBeInTheDocument();
    expect(within(dialog).getByText(/1 app rule · 2 dictionary packs/)).toBeInTheDocument();
    expect(within(dialog).getByText(/importing with Replace changes the shortcut/)).toBeInTheDocument();
    expect(within(dialog).getByText("Compatibility warnings")).toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "Replace my settings" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
    expect(within(dialog).getByRole("radio", { name: "Only add words and rules" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });

  it("imports with replace when selected and reloads settings and writing settings", async () => {
    const rawJson = JSON.stringify({ schema_version: 1 });
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "open_profile_file") return Promise.resolve(rawJson);
      if (command === "inspect_profile_json") return Promise.resolve({ ...preview, warnings: [] });
      if (command === "import_profile_json") return Promise.resolve(importResult);
      return Promise.resolve(undefined);
    });

    render(<ProfileBackupCard />);
    await userEvent.click(screen.getByRole("button", { name: "Import profile" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("radio", { name: "Replace my settings" }));
    await userEvent.click(within(dialog).getByRole("button", { name: "Import profile" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("import_profile_json", {
        rawJson,
        mode: "replace",
      }),
    );
    await waitFor(() => expect(mocks.refreshSettings).toHaveBeenCalledOnce());
    expect(mocks.reloadWritingSettings).toHaveBeenCalledOnce();
    expect(toast.success).toHaveBeenCalledWith(
      "Profile imported",
      expect.objectContaining({ description: expect.stringContaining("Your settings were replaced.") }),
    );
  });

  it("merges by default, keeping this computer's settings", async () => {
    const rawJson = JSON.stringify({ schema_version: 1 });
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "open_profile_file") return Promise.resolve(rawJson);
      if (command === "inspect_profile_json") return Promise.resolve({ ...preview, warnings: [] });
      if (command === "import_profile_json") return Promise.resolve({ ...importResult, mode: "merge" });
      return Promise.resolve(undefined);
    });

    render(<ProfileBackupCard />);
    await userEvent.click(screen.getByRole("button", { name: "Import profile" }));
    const dialog = await screen.findByRole("dialog");
    await userEvent.click(within(dialog).getByRole("button", { name: "Import profile" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("import_profile_json", {
        rawJson,
        mode: "merge",
      }),
    );
    expect(toast.success).toHaveBeenCalledWith(
      "Profile merged",
      expect.objectContaining({ description: expect.stringContaining("App preferences were kept") }),
    );
  });

  it("shows an error toast when inspection fails", async () => {
    vi.mocked(invoke).mockImplementation((command: string) => {
      if (command === "open_profile_file") return Promise.resolve("{}");
      if (command === "inspect_profile_json") return Promise.reject("unsupported schema");
      return Promise.resolve(undefined);
    });

    render(<ProfileBackupCard />);
    await userEvent.click(screen.getByRole("button", { name: "Import profile" }));

    await waitFor(() => expect(toast.error).toHaveBeenCalledWith("unsupported schema"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});
