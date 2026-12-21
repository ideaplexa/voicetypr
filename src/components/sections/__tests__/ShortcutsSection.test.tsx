import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke, type InvokeArgs } from "@tauri-apps/api/core";
import { ShortcutsSection } from "../ShortcutsSection";
import type { ShortcutActionDefinition, ShortcutSettings } from "@/types/shortcuts";
import { toast } from "sonner";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@/lib/platform", () => ({
  isMacOS: true,
  isWindows: false,
  isLinux: false,
}));

vi.mock("sonner", () => ({
  toast: {
    error: vi.fn(),
    success: vi.fn(),
  },
}));

const actionDefinitions: ShortcutActionDefinition[] = [
  {
    action: "toggle_recording",
    label: "Toggle Recording",
    description: "Start or stop recording from anywhere.",
    section: "Recording",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "hold_to_record",
    label: "Hold to Record",
    description: "Record only while the shortcut is held.",
    section: "Recording",
    recommended_trigger: "hold",
    allows_single_key: true,
  },
  {
    action: "command_mode",
    label: "Command Mode",
    description: "Edit selected text or generate new text with your own AI provider.",
    section: "Recording",
    recommended_trigger: "pressed",
    allows_single_key: false,
  },
  {
    action: "dictate_and_send",
    label: "Dictate and send",
    description: "Start or stop a dictation that presses Enter after pasting.",
    section: "Recording",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "cancel_recording",
    label: "Cancel Recording",
    description: "Cancel the current recording.",
    section: "Recording",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "copy_last_transcription",
    label: "Copy Last Transcription",
    description: "Copy the most recent transcript to the clipboard.",
    section: "History",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "paste_last_transcription",
    label: "Paste Last Transcription",
    description: "Paste the most recent transcript.",
    section: "History",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "toggle_ai_formatting",
    label: "Toggle Polish",
    description: "Turn Polish on or off.",
    section: "Polish",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "undo_polish",
    label: "Undo last AI edit",
    description: "Put back what was there before the last AI edit.",
    section: "Polish",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
  {
    action: "open_dashboard",
    label: "Open Voicetypr",
    description: "Show the Voicetypr main window.",
    section: "App",
    recommended_trigger: "pressed",
    allows_single_key: true,
  },
];

function arrangeInvoke(
  settings: ShortcutSettings = { bindings: [] },
  onUpdate: (
    submittedSettings: ShortcutSettings,
  ) => ShortcutSettings | Promise<ShortcutSettings> = (submittedSettings) => submittedSettings,
  options: { rejectSettings?: Error } = {},
) {
  const invokeMock = vi.mocked(invoke);

  invokeMock.mockImplementation((command: string, args?: unknown) => {
    if (command === "list_shortcut_actions") {
      return Promise.resolve(actionDefinitions);
    }

    if (command === "check_recording_shortcut") {
      const { shortcut } = args as { shortcut: { kind: string; shortcut?: string } };
      return Promise.resolve(
        shortcut.kind === "combo" && shortcut.shortcut === "Escape"
          ? { ok: false, reason: "reserved_escape", message: "Escape is reserved for recording cancellation", suggested: null }
          : { ok: true },
      );
    }

    if (command === "get_shortcut_settings") {
      return options.rejectSettings
        ? Promise.reject(options.rejectSettings)
        : Promise.resolve(settings);
    }

    if (command === "update_shortcut_settings") {
      return Promise.resolve(onUpdate((args as { settings: ShortcutSettings }).settings)).then(
        (updatedSettings) => {
          settings = updatedSettings;
          return settings;
        },
      );
    }

    return Promise.resolve(undefined);
  });
}

describe("ShortcutsSection", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    arrangeInvoke();
  });

  it("loads action rows with empty default settings", async () => {
    render(<ShortcutsSection />);

    await waitFor(() => {
      expect(screen.getByRole("heading", { name: "Recording" })).toBeInTheDocument();
      expect(screen.getByRole("heading", { name: "History" })).toBeInTheDocument();
      expect(screen.getByRole("heading", { name: "Polish" })).toBeInTheDocument();
      expect(screen.getByRole("heading", { name: "App" })).toBeInTheDocument();
    });

    // Toggle/Hold Recording are the PRIMARY recording trigger and are managed in
    // General Settings, so they must NOT appear here. Cancel Recording stays.
    expect(screen.queryByText("Toggle Recording")).not.toBeInTheDocument();
    expect(screen.queryByText("Hold to Record")).not.toBeInTheDocument();
    expect(screen.getByText("Cancel Recording")).toBeInTheDocument();
    expect(
      screen.getByText("Press Escape twice while recording to cancel the current take."),
    ).toBeInTheDocument();
    expect(screen.getByText("Copy Last Transcription")).toBeInTheDocument();
    expect(screen.getByText("Undo last AI edit")).toBeInTheDocument();
    expect(screen.getByText("Toggle Polish")).toBeInTheDocument();
    expect(screen.getByText("Open Voicetypr")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Set shortcut" })).toHaveLength(
      actionDefinitions.filter(
        (a) => a.action !== "toggle_recording" && a.action !== "hold_to_record",
      ).length,
    );
    expect(screen.queryByText("0 of 5 single-key shortcuts used.")).not.toBeInTheDocument();
    expect(screen.queryByText("0 bindings configured")).not.toBeInTheDocument();
  });

  it("adds a copy-last shortcut and sends the full settings object", async () => {
    const user = userEvent.setup();
    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}{Shift>}c{/Shift}{/Alt}");
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({
              action: "copy_last_transcription",
              shortcut: "Alt+Shift+C",
              trigger: "pressed",
              enabled: true,
              allow_risky_combo: false,
            }),
          ],
        },
      });
    });
  });

  it.each([["Dictate and send", "dictate_and_send"], ["Command Mode", "command_mode"]])("saves %s as a pressed toggle", async (label, action) => {
    const user = userEvent.setup();
    render(<ShortcutsSection />);

    const sendRow = await screen.findByRole("group", { name: label });
    await user.click(within(sendRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Control>}{Alt>}s{/Alt}{/Control}");
    await waitFor(() => expect(within(sendRow).getByRole("button", { name: "Save" })).toBeEnabled());
    await user.click(within(sendRow).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("check_recording_shortcut", {
        shortcut: { kind: "combo", shortcut: "Control+Alt+S" },
      });
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({
              action,
              shortcut: "Control+Alt+S",
              trigger: "pressed",
              enabled: true,
            }),
          ],
        },
      });
    });
  });

  it("blocks duplicate shortcuts before saving and names the assigned action", async () => {
    const user = userEvent.setup();
    arrangeInvoke({
      bindings: [
        {
          id: "copy-binding",
          action: "copy_last_transcription",
          shortcut: "Alt+C",
          trigger: "pressed",
          enabled: true,
          allow_risky_combo: false,
        },
      ],
    });

    render(<ShortcutsSection />);

    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent("Alt+C is already assigned to Copy Last Transcription.");
    expect(within(notice).getByRole("button", { name: "Choose another key" })).toBeInTheDocument();
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_shortcut_settings"),
    ).toHaveLength(0);
  });

  it("refuses a change made to a list that changed elsewhere, loads the latest and applies it there on Try again", async () => {
    const user = userEvent.setup();
    const elsewhere = {
      id: "copy-binding",
      action: "copy_last_transcription",
      shortcut: "Alt+C",
      trigger: "pressed",
      enabled: true,
      allow_risky_combo: false,
    } as const;
    let stored: ShortcutSettings = { bindings: [] };
    arrangeInvoke(stored, (submitted) => submitted);
    const base = vi.mocked(invoke).getMockImplementation();
    vi.mocked(invoke).mockImplementation((command: string, args?: InvokeArgs) => {
      if (command === "get_shortcut_settings") return Promise.resolve(stored);
      if (command === "update_shortcut_settings") {
        const { settings, expected } = args as unknown as { settings: ShortcutSettings; expected: ShortcutSettings };
        if (JSON.stringify(expected.bindings) !== JSON.stringify(stored.bindings)) {
          return Promise.reject("Your shortcuts changed since this list was loaded, so this change wasn't saved.");
        }
        stored = settings;
        return Promise.resolve(stored);
      }
      return base?.(command, args) ?? Promise.resolve(undefined);
    });

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    // Another window saves a row after this list was loaded.
    stored = { bindings: [elsewhere] };
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}v{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent("Your shortcuts changed since this list was loaded");
    expect(stored.bindings).toEqual([elsewhere]);

    await user.click(within(notice).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(stored.bindings).toEqual([
      elsewhere,
      expect.objectContaining({ action: "paste_last_transcription", shortcut: "Alt+V" }),
    ]);
  });

  it("says an edited row was removed elsewhere instead of reporting it saved, and adds it again on request", async () => {
    const user = userEvent.setup();
    const copy = {
      id: "copy-binding",
      action: "copy_last_transcription",
      shortcut: "Alt+C",
      trigger: "pressed",
      enabled: true,
      allow_risky_combo: false,
    } as const;
    let stored: ShortcutSettings = { bindings: [copy] };
    arrangeInvoke(stored, (submitted) => submitted);
    const base = vi.mocked(invoke).getMockImplementation();
    vi.mocked(invoke).mockImplementation((command: string, args?: InvokeArgs) => {
      if (command === "get_shortcut_settings") return Promise.resolve(stored);
      if (command === "update_shortcut_settings") {
        const { settings, expected } = args as unknown as { settings: ShortcutSettings; expected: ShortcutSettings };
        if (JSON.stringify(expected.bindings) !== JSON.stringify(stored.bindings)) {
          return Promise.reject("Your shortcuts changed since this list was loaded, so this change wasn't saved.");
        }
        stored = settings;
        return Promise.resolve(stored);
      }
      return base?.(command, args) ?? Promise.resolve(undefined);
    });

    render(<ShortcutsSection />);
    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    // Another window removes the row while it is being edited.
    stored = { bindings: [] };
    await user.click(within(copyRow).getByRole("button", { name: "Edit" }));
    await user.keyboard("{Alt>}{Shift>}c{/Shift}{/Alt}");
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));
    const changed = await screen.findByRole("alert");
    expect(changed).toHaveTextContent("Your shortcuts changed since this list was loaded");

    await user.click(within(changed).getByRole("button", { name: "Try again" }));
    const removed = await screen.findByText("This shortcut was removed in another window, so this change wasn't saved.");
    expect(stored.bindings).toEqual([]);
    expect(toast.success).not.toHaveBeenCalled();

    await user.click(within(screen.getByRole("alert")).getByRole("button", { name: "Add it again" }));
    await waitFor(() => expect(removed).not.toBeInTheDocument());
    expect(stored.bindings).toEqual([
      expect.objectContaining({ action: "copy_last_transcription", shortcut: "Alt+Shift+C" }),
    ]);
  });

  it("lets a removed row whose key was taken elsewhere be added again with another key", async () => {
    const user = userEvent.setup();
    const copy = {
      id: "copy-binding",
      action: "copy_last_transcription",
      shortcut: "Alt+C",
      trigger: "pressed",
      enabled: true,
      allow_risky_combo: false,
    } as const;
    const paste = {
      id: "paste-binding",
      action: "paste_last_transcription",
      shortcut: "Alt+Shift+C",
      trigger: "pressed",
      enabled: true,
      allow_risky_combo: false,
    } as const;
    let stored: ShortcutSettings = { bindings: [copy] };
    arrangeInvoke(stored, (submitted) => submitted);
    const base = vi.mocked(invoke).getMockImplementation();
    vi.mocked(invoke).mockImplementation((command: string, args?: InvokeArgs) => {
      if (command === "get_shortcut_settings") return Promise.resolve(stored);
      if (command === "update_shortcut_settings") {
        const { settings, expected } = args as unknown as { settings: ShortcutSettings; expected: ShortcutSettings };
        if (JSON.stringify(expected.bindings) !== JSON.stringify(stored.bindings)) {
          return Promise.reject("Your shortcuts changed since this list was loaded, so this change wasn't saved.");
        }
        stored = settings;
        return Promise.resolve(stored);
      }
      return base?.(command, args) ?? Promise.resolve(undefined);
    });

    render(<ShortcutsSection />);
    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    // Another window removes the row and gives its new key to another action.
    stored = { bindings: [paste] };
    await user.click(within(copyRow).getByRole("button", { name: "Edit" }));
    await user.keyboard("{Alt>}{Shift>}c{/Shift}{/Alt}");
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));
    await user.click(within(await screen.findByRole("alert")).getByRole("button", { name: "Try again" }));
    await user.click(
      within(await screen.findByRole("alert")).getByRole("button", { name: "Add it again" }),
    );
    const taken = await screen.findByRole("alert");
    expect(taken).toHaveTextContent("Alt+Shift+C is already assigned to Paste Last Transcription.");

    await user.click(within(taken).getByRole("button", { name: "Choose another key" }));
    await user.keyboard("{Alt>}x{/Alt}");
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(stored.bindings).toEqual([
        paste,
        expect.objectContaining({ action: "copy_last_transcription", shortcut: "Alt+X" }),
      ]),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("drops a taken-key notice once its unsaved row is removed, leaving every control usable", async () => {
    const user = userEvent.setup();
    arrangeInvoke({
      bindings: [
        {
          id: "copy-binding",
          action: "copy_last_transcription",
          shortcut: "Alt+C",
          trigger: "pressed",
          enabled: true,
          allow_risky_combo: false,
        },
      ],
    });

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    await screen.findByRole("alert");

    await user.click(within(pasteRow).getByRole("button", { name: "Remove" }));

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(within(pasteRow).getByRole("button", { name: "Set shortcut" })).toBeEnabled();
  });

  it("brings back a cancelled row when its taken-key notice is acted on", async () => {
    const user = userEvent.setup();
    arrangeInvoke(
      {
        bindings: [
          {
            id: "copy-binding",
            action: "copy_last_transcription",
            shortcut: "Alt+C",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
          },
        ],
      },
      (submitted) => submitted,
    );

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    const notice = await screen.findByRole("alert");
    await user.click(within(pasteRow).getByRole("button", { name: "Edit" }));
    await user.click(within(pasteRow).getByRole("button", { name: "Cancel" }));

    await user.click(within(notice).getByRole("button", { name: "Choose another key" }));
    await user.keyboard("{Alt>}x{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({ id: "copy-binding" }),
            expect.objectContaining({ action: "paste_last_transcription", shortcut: "Alt+X" }),
          ],
        },
      }),
    );
  });

  it("ends an edit whose row a retried removal takes away, leaving every control usable", async () => {
    const user = userEvent.setup();
    let failNext = true;
    arrangeInvoke(
      {
        bindings: [
          {
            id: "copy-binding",
            action: "copy_last_transcription",
            shortcut: "Alt+C",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
          },
        ],
      },
      (submitted) => submitted,
    );
    const base = vi.mocked(invoke).getMockImplementation();
    vi.mocked(invoke).mockImplementation((command: string, args?: InvokeArgs) => {
      if (command === "update_shortcut_settings" && failNext) {
        failNext = false;
        return Promise.reject("Voicetypr couldn't save your shortcut to disk, so nothing changed.");
      }
      return base?.(command, args) ?? Promise.resolve(undefined);
    });

    render(<ShortcutsSection />);
    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Remove" }));
    const notice = await screen.findByRole("alert");
    await user.click(within(copyRow).getByRole("button", { name: "Edit" }));
    await user.click(within(notice).getByRole("button", { name: "Try again" }));

    await waitFor(() =>
      expect(within(copyRow).getByRole("button", { name: "Set shortcut" })).toBeEnabled(),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("keeps an edit and its key when Save is pressed while another row's save is still running", async () => {
    const user = userEvent.setup();
    arrangeInvoke(
      {
        bindings: [
          {
            id: "copy-binding",
            action: "copy_last_transcription",
            shortcut: "Alt+C",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
          },
        ],
      },
      (submitted) => submitted,
    );
    const base = vi.mocked(invoke).getMockImplementation();
    let removals = 0;
    let finishRemoval: (() => void) | null = null;
    vi.mocked(invoke).mockImplementation((command: string, args?: InvokeArgs) => {
      if (command === "update_shortcut_settings" && removals < 2) {
        removals += 1;
        if (removals === 1) {
          return Promise.reject("Voicetypr couldn't save your shortcut to disk, so nothing changed.");
        }
        return new Promise((resolve) => {
          finishRemoval = () => resolve((args as unknown as { settings: ShortcutSettings }).settings);
        });
      }
      return base?.(command, args) ?? Promise.resolve(undefined);
    });

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    const copyRow = screen.getByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Remove" }));
    const notice = await screen.findByRole("alert");
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}x{/Alt}");
    await user.click(within(notice).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(finishRemoval).not.toBeNull());
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    expect(within(pasteRow).getByRole("button", { name: "Save" })).toBeInTheDocument();
    finishRemoval!();
    await waitFor(() =>
      expect(within(copyRow).getByRole("button", { name: "Set shortcut" })).toBeInTheDocument(),
    );
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: { bindings: [] },
        settings: {
          bindings: [expect.objectContaining({ action: "paste_last_transcription", shortcut: "Alt+X" })],
        },
      }),
    );
  });

  it("leaves another row's open edit alone when a taken-key notice is acted on", async () => {
    const user = userEvent.setup();
    arrangeInvoke(
      {
        bindings: [
          {
            id: "copy-binding",
            action: "copy_last_transcription",
            shortcut: "Alt+C",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
          },
        ],
      },
      (submitted) => submitted,
    );

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    const copyRow = screen.getByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    const notice = await screen.findByRole("alert");
    await user.click(within(copyRow).getByRole("button", { name: "Edit" }));
    await user.keyboard("{Alt>}y{/Alt}");

    await user.click(within(notice).getByRole("button", { name: "Choose another key" }));

    expect(screen.getByRole("alert")).toBeInTheDocument();
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [expect.objectContaining({ id: "copy-binding", shortcut: "Alt+Y" })],
        },
      }),
    );
  });

  it("keeps a key typed again in the same row when its taken-key notice is acted on", async () => {
    const user = userEvent.setup();
    arrangeInvoke(
      {
        bindings: [
          {
            id: "copy-binding",
            action: "copy_last_transcription",
            shortcut: "Alt+C",
            trigger: "pressed",
            enabled: true,
            allow_risky_combo: false,
          },
        ],
      },
      (submitted) => submitted,
    );

    render(<ShortcutsSection />);
    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));
    const notice = await screen.findByRole("alert");
    await user.click(within(pasteRow).getByRole("button", { name: "Edit" }));
    await user.keyboard("{Alt>}y{/Alt}");

    await user.click(within(notice).getByRole("button", { name: "Choose another key" }));
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({ id: "copy-binding" }),
            expect.objectContaining({ action: "paste_last_transcription", shortcut: "Alt+Y" }),
          ],
        },
      }),
    );
  });

  it("keeps a save that couldn't be written on screen with its reason until it's tried again", async () => {
    const user = userEvent.setup();
    let failing = true;
    arrangeInvoke({ bindings: [] }, (submitted) => {
      if (failing) throw "Voicetypr couldn't save your shortcut to disk, so nothing changed.";
      return submitted;
    });

    render(<ShortcutsSection />);

    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}v{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent(
      "Voicetypr couldn't save your shortcut to disk, so nothing changed.",
    );
    expect(toast.error).not.toHaveBeenCalled();

    failing = false;
    await user.click(within(notice).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "update_shortcut_settings"),
    ).toHaveLength(2);
  });

  it("allows reusing a shortcut from a disabled binding", async () => {
    const user = userEvent.setup();
    arrangeInvoke({
      bindings: [
        {
          id: "copy-binding",
          action: "copy_last_transcription",
          shortcut: "Alt+C",
          trigger: "pressed",
          enabled: false,
          allow_risky_combo: false,
        },
      ],
    });

    render(<ShortcutsSection />);

    const pasteRow = await screen.findByRole("group", { name: "Paste Last Transcription" });
    await user.click(within(pasteRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}c{/Alt}");
    await user.click(within(pasteRow).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({
              id: "copy-binding",
              enabled: false,
            }),
            expect.objectContaining({
              action: "paste_last_transcription",
              shortcut: "Alt+C",
              enabled: true,
            }),
          ],
        },
      });
    });
    expect(screen.queryByText(/already assigned/)).not.toBeInTheDocument();
  });

  it("uses the shortcut settings returned by the backend after saving", async () => {
    const user = userEvent.setup();
    arrangeInvoke({ bindings: [] }, (submittedSettings) => ({
      bindings: submittedSettings.bindings.map((binding) => ({
        ...binding,
        shortcut: "Alt+R",
      })),
    }));

    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Set shortcut" }));
    await user.keyboard("{Alt>}{Shift>}c{/Shift}{/Alt}");
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      // Backend returned "Alt+R"; verify the read-mode display reflects it (not the submitted "Alt+Shift+C")
      const display = within(copyRow).getByLabelText("Copy Last Transcription shortcut");
      expect(display).toHaveTextContent("Alt+R");
      expect(display).not.toHaveTextContent("Shift");
    });
  });

  it("does not show a single-key toggle on a non-recording action", async () => {
    const user = userEvent.setup();
    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Set shortcut" }));

    expect(
      within(copyRow).queryByRole("switch", { name: "Use a single key" }),
    ).not.toBeInTheDocument();
    expect(
      within(copyRow).queryByRole("switch", { name: "Hold to talk (push-to-talk)" }),
    ).not.toBeInTheDocument();
  });

  it("saves a single-key F1 binding on a non-recording action", async () => {
    const user = userEvent.setup();
    arrangeInvoke({ bindings: [] });
    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    await user.click(within(copyRow).getByRole("button", { name: "Set shortcut" }));

    fireEvent.keyDown(window, { key: "F1", code: "F1" });
    await waitFor(() => {
      expect(within(copyRow).getByRole("button", { name: "Save" })).toBeEnabled();
    });
    await user.click(within(copyRow).getByRole("button", { name: "Save" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: {
          bindings: [
            expect.objectContaining({
              action: "copy_last_transcription",
              shortcut: "F1",
              allow_risky_combo: true,
            }),
          ],
        },
      });
    });
  });

  it("removes an existing binding via Remove (no delete button or enable switch)", async () => {
    const user = userEvent.setup();
    arrangeInvoke({
      bindings: [
        {
          id: "copy-binding",
          action: "copy_last_transcription",
          shortcut: "Alt+C",
          trigger: "pressed",
          enabled: true,
          allow_risky_combo: false,
        },
      ],
    });
    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    expect(within(copyRow).queryByRole("button", { name: /Delete/ })).not.toBeInTheDocument();
    expect(within(copyRow).queryByRole("switch", { name: /enabled/ })).not.toBeInTheDocument();

    await user.click(within(copyRow).getByRole("button", { name: "Remove" }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("update_shortcut_settings", {
        expected: expect.anything(),
        settings: { bindings: [] },
      });
    });
  });

  it("offers only one shortcut slot per action (no add-another button once set)", async () => {
    arrangeInvoke({
      bindings: [
        {
          id: "copy-binding",
          action: "copy_last_transcription",
          shortcut: "Alt+C",
          trigger: "pressed",
          enabled: true,
          allow_risky_combo: false,
        },
      ],
    });
    render(<ShortcutsSection />);

    const copyRow = await screen.findByRole("group", { name: "Copy Last Transcription" });
    expect(within(copyRow).queryByRole("button", { name: "Set shortcut" })).not.toBeInTheDocument();
    expect(within(copyRow).queryByRole("button", { name: "Add shortcut" })).not.toBeInTheDocument();
    expect(within(copyRow).getByRole("button", { name: "Edit" })).toBeInTheDocument();
  });
});
