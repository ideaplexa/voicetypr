import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RecordingSettings } from "../RecordingSettings";
import { invoke } from "@tauri-apps/api/core";
import { emitMockEvent } from "@/test/setup";
import { useWritingSettings } from "@/state/writingSettings";
import { defaultWritingSettings } from "@/types/writing";

const mockUpdateSettings = vi.fn().mockResolvedValue(undefined);
const mockRefreshSettings = vi.fn().mockResolvedValue(undefined);
const baseSettings = {
  recording_mode: "toggle",
  hotkey: "CommandOrControl+Shift+Space",
  keep_transcription_in_clipboard: false,
  play_sound_on_recording: true,
  play_sound_on_transcription_complete: true,
  play_sound_on_paste_success: true,
  pill_indicator_mode: "when_recording",
  pill_indicator_style: "compact",
  pill_indicator_position: "bottom-center",
  pill_indicator_offset: 10,
};

let mockSettings = { ...baseSettings };

vi.mock("@/contexts/SettingsContext", () => ({
  useSettings: () => ({
    settings: mockSettings,
    updateSettings: mockUpdateSettings,
    refreshSettings: mockRefreshSettings,
  }),
}));

vi.mock("@/contexts/ReadinessContext", () => ({
  useCanAutoInsert: () => true,
}));

vi.mock("@/lib/platform", () => ({
  isMacOS: false,
  isWindows: false,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ isVisible: () => Promise.resolve(true) }),
}));

vi.mock("@tauri-apps/plugin-autostart", () => ({
  enable: vi.fn().mockResolvedValue(undefined),
  disable: vi.fn().mockResolvedValue(undefined),
  isEnabled: vi.fn().mockResolvedValue(false),
}));

// Mock HotkeyInput with buttons to simulate combo and bare-modifier captures
vi.mock("@/components/HotkeyInput", () => ({
  HotkeyInput: ({
    onChange,
    onBareModifier,
  }: {
    onChange?: (v: string) => void;
    onBareModifier?: (spec: { modifier: string; side: string }) => void;
  }) => (
    <div data-testid="hotkey-input">
      <button data-testid="mock-trigger-combo" onClick={() => onChange?.("Control+Space")} />
      <button
        data-testid="mock-trigger-bare-modifier"
        onClick={() => onBareModifier?.({ modifier: "control", side: "left" })}
      />
    </div>
  ),
}));

vi.mock("@/components/ui/scroll-area", () => ({
  ScrollArea: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

// Mock Switch with actual interactive behavior for testing
vi.mock("@/components/ui/switch", () => ({
  Switch: ({
    id,
    checked,
    onCheckedChange,
    disabled,
    "aria-label": ariaLabel,
  }: {
    id?: string;
    checked?: boolean;
    onCheckedChange?: (checked: boolean) => void;
    disabled?: boolean;
    "aria-label"?: string;
  }) => (
    <button
      type="button"
      role="switch"
      id={id}
      aria-label={ariaLabel}
      data-testid={id ? `switch-${id}` : "switch"}
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onCheckedChange?.(!checked)}
    />
  ),
}));

// Mock Select with interactive behavior
vi.mock("@/components/ui/select", () => ({
  Select: ({
    children,
    value,
    onValueChange,
  }: {
    children: React.ReactNode;
    value?: string;
    onValueChange?: (value: string) => void;
  }) => (
    <div
      data-testid="select"
      data-value={value}
      onClick={() => onValueChange?.(value === "compact" ? "full" : value === "when_recording" ? "always" : "top-center")}
    >
      {children}
    </div>
  ),
  SelectTrigger: ({ children, className, "aria-label": ariaLabel }: { children: React.ReactNode; className?: string; "aria-label"?: string }) => (
    <button type="button" data-testid="select-trigger" className={className} aria-label={ariaLabel}>
      {children}
    </button>
  ),
  SelectContent: ({ children }: { children: React.ReactNode }) => (
    <div data-testid="select-content">{children}</div>
  ),
  SelectItem: ({ children, value }: { children: React.ReactNode; value: string }) => (
    <div data-testid={`select-item-${value}`} data-value={value}>
      {children}
    </div>
  ),
  SelectValue: () => <span data-testid="select-value" />,
}));

vi.mock("@/components/MicrophoneSelection", () => ({
  MicrophoneSelection: () => <div data-testid="microphone-selection" />,
}));

vi.mock("../NetworkSharingCard", () => ({
  NetworkSharingCard: () => <div data-testid="network-sharing-card" />,
}));

/** Default invoke behavior: autostart=false, shortcut_settings empty, everything else undefined */
function setupDefaultInvoke() {
  vi.mocked(invoke).mockImplementation((cmd: string, args?: unknown) => {
    const request = (args as { request?: { value: string; mode: string; kind: string } } | undefined)?.request;
    if (cmd === "get_autostart_status") return Promise.resolve(false);
    if (cmd === "check_recording_shortcut") return Promise.resolve({ ok: true });
    if (cmd === "set_primary_recording_shortcut") return Promise.resolve({ hotkey: request?.kind === "combo" ? request.value : null, binding: null, mode: request?.mode });
    if (cmd === "get_effective_primary_shortcut") return Promise.resolve({ hotkey: mockSettings.hotkey || "CommandOrControl+Shift+Space", binding: null, mode: mockSettings.recording_mode === "push_to_talk" ? "hold" : "toggle" });
    if (cmd === "get_writing_settings") return Promise.resolve({});
    return Promise.resolve(undefined);
  });
}

beforeEach(() => {
  useWritingSettings.setState({ settings: defaultWritingSettings, loaded: false });
});

function openPillSettings() {
  fireEvent.click(screen.getByRole("button", { name: "Pill settings" }));
}

function openSoundsCustomize() {
  fireEvent.click(screen.getByRole("button", { name: "Customize" }));
}

function openMore() {
  fireEvent.click(screen.getByRole("button", { name: "More recording settings" }));
}

describe("Recording screen", () => {
  beforeEach(() => {
    mockSettings = { ...baseSettings };
    vi.clearAllMocks();
    setupDefaultInvoke();
  });

  it("shows the four calm recording sections and their visible controls", () => {
    render(<RecordingSettings />);
    for (const title of [
      "Start talking",
      "Shortcut",
      "Mode",
      "Microphone",
      "Pill",
      "Voice commands & editing",
      "After dictation",
      "Paste automatically",
      "Keep in clipboard",
      "Pause media during recording",
      "More",
    ]) {
      expect(screen.getByText(title)).toBeInTheDocument();
    }
    expect(
      screen.getByText("Your shortcut, the pill, and what happens after you speak."),
    ).toBeInTheDocument();
    expect(screen.getByText("Start a dictation to see the level.")).toBeInTheDocument();
    expect(screen.getByText("Works in any app.")).toBeInTheDocument();
    openSoundsCustomize();
    for (const title of ["Recording started", "Transcript ready", "Paste completed"]) {
      expect(screen.getByText(title)).toBeInTheDocument();
    }
  });

  it("saves Tap or hold on the current primary shortcut", async () => {
    render(<RecordingSettings />);
    fireEvent.click(screen.getByRole("button", { name: "Tap or hold" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", {
      request: { kind: "combo", value: "CommandOrControl+Shift+Space", mode: "hybrid" },
    }));
  });

  it("switches the recording mode through one backend command", async () => {
    render(<RecordingSettings />);
    fireEvent.click(screen.getByRole("button", { name: "Hold to talk" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "combo", value: "CommandOrControl+Shift+Space", mode: "hold" } }));
  });

  it("opens the existing hotkey capture from Change", () => {
    render(<RecordingSettings />);
    fireEvent.click(screen.getByRole("button", { name: "Change" }));
    expect(screen.getByTestId("hotkey-input")).toBeInTheDocument();
  });

  it("keeps the shortcut key caps visible", () => {
    render(<RecordingSettings />);
    expect(screen.getByLabelText("Current shortcut: Ctrl+Shift+Space")).toBeInTheDocument();
    expect(screen.getByText("Ctrl")).toBeInTheDocument();
    expect(screen.getByText("Shift")).toBeInTheDocument();
    const cap = screen.getByText("Ctrl");
    expect(cap.tagName).toBe("KBD");
    expect(cap).toHaveClass("font-sans", "bg-secondary", "rounded-[9px]", "border");
  });

  it("shows microphone level only during recording", async () => {
    render(<RecordingSettings />);
    expect(screen.queryByRole("meter", { name: "Microphone level" })).not.toBeInTheDocument();
    await act(async () => {
      emitMockEvent("recording-state-changed", { state: "recording" });
    });
    const meter = await screen.findByRole("meter", { name: "Microphone level" });
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_audio_meter_active", { active: true }));
    await act(async () => {
      emitMockEvent("audio-level", 0.42);
    });
    // Painted from requestAnimationFrame, not React state.
    await waitFor(() => expect(meter).toHaveAttribute("aria-valuenow", "42"));
    expect(invoke).toHaveBeenCalledWith("set_audio_meter_active", { active: true });
    await act(async () => {
      emitMockEvent("recording-state-changed", { state: "idle" });
    });
    expect(screen.queryByRole("meter", { name: "Microphone level" })).not.toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("set_audio_meter_active", { active: false });
  });

  it("hides pill position and detail when visibility is never", () => {
    mockSettings.pill_indicator_mode = "never";
    render(<RecordingSettings />);
    expect(screen.queryByText("Position")).not.toBeInTheDocument();
    expect(screen.queryByText("Detail")).not.toBeInTheDocument();
  });

  it("changes the pill position using the existing setting", async () => {
    render(<RecordingSettings />);
    const position = screen.getByText("Position").closest("div")?.parentElement;
    expect(position).not.toBeNull();
    fireEvent.click(position!.querySelector("[data-testid=select]")!);
    await waitFor(() =>
      expect(mockUpdateSettings).toHaveBeenCalledWith({ pill_indicator_position: "top-center" }),
    );
  });

  it("keeps command-line dictation off until the switch in More is turned on", async () => {
    render(<RecordingSettings />);
    expect(screen.queryByText("Start from the command line")).not.toBeInTheDocument();
    openMore();
    const more = screen.getByRole("heading", { name: "More" }).closest("section")!;
    expect(within(more).getByText("Start from the command line")).toBeInTheDocument();
    expect(within(more).getByText("Allow agent access to the last saved recording")).toBeInTheDocument();
    const toggle = within(more).getByTestId("switch-allow-cli-dictation");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(mockUpdateSettings).toHaveBeenCalledWith({ allow_cli_dictation: true }),
    );
  });

  it("shows a compact Sounds summary and reveals the three sound switches inline", () => {
    render(<RecordingSettings />);
    const afterDictation = screen.getByRole("heading", { name: "After dictation" }).closest("section")!;
    expect(within(afterDictation).getByText("Sounds")).toBeInTheDocument();
    expect(within(afterDictation).getByText("All on")).toBeInTheDocument();
    expect(screen.queryByText("Recording started")).not.toBeInTheDocument();
    openSoundsCustomize();
    for (const label of ["Recording started", "Transcript ready", "Paste completed"]) {
      expect(within(afterDictation).getByText(label)).toBeInTheDocument();
      expect(within(afterDictation).getByRole("switch", { name: label })).toBeInTheDocument();
    }
    openMore();
    const more = screen.getByRole("heading", { name: "More" }).closest("section")!;
    for (const label of ["Recording started", "Transcript ready", "Paste completed"]) {
      expect(within(more).queryByText(label)).not.toBeInTheDocument();
    }
  });

  it("preserves each audio feedback setting", () => {
    render(<RecordingSettings />);
    openSoundsCustomize();
    fireEvent.click(screen.getByTestId("switch-sound-on-recording"));
    fireEvent.click(screen.getByTestId("switch-sound-on-transcription-complete"));
    fireEvent.click(screen.getByTestId("switch-sound-on-paste-success"));
    expect(mockUpdateSettings).toHaveBeenCalledWith({ play_sound_on_recording: false });
    expect(mockUpdateSettings).toHaveBeenCalledWith({
      play_sound_on_transcription_complete: false,
    });
    expect(mockUpdateSettings).toHaveBeenCalledWith({ play_sound_on_paste_success: false });
  });

  it("gives every Recording switch and select an accessible name", () => {
    render(<RecordingSettings />);
    openSoundsCustomize();
    openMore();
    openPillSettings();
    for (const control of [...screen.getAllByRole("switch"), ...screen.getAllByTestId("select-trigger")]) {
      expect(control).toHaveAccessibleName();
    }
    expect(screen.getByRole("switch", { name: "Transcript ready" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Paste completed" })).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Recording started" })).toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "Sounds" })).not.toBeInTheDocument();
  });


  it("persists the voice commands toggle through the real writing settings path", async () => {
    render(<RecordingSettings />);
    const toggle = await screen.findByRole("switch", { name: "Voice commands & editing" });
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("update_writing_settings", {
        settings: expect.objectContaining({ editing_commands: true }),
      }),
    );
  });

  it("reveals the voice command table inline", async () => {
    render(<RecordingSettings />);
    expect(screen.queryByText("new paragraph")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show voice commands" }));
    for (const command of ["new line", "new paragraph", "undo that", "delete that", "select all", "send"]) {
      expect(await screen.findByText(command)).toBeInTheDocument();
    }
  });
});

describe("Recording pill behavior", () => {
  beforeEach(() => {
    mockSettings = { ...baseSettings };
    vi.clearAllMocks();
    setupDefaultInvoke();
  });

  it.each(["always", "when_recording"] as const)("shows position and detail when visibility is %s", (mode) => {
    mockSettings.pill_indicator_mode = mode;
    render(<RecordingSettings />);
    expect(screen.getByText("Position")).toBeInTheDocument();
    expect(screen.queryByText("Detail")).not.toBeInTheDocument();
    openPillSettings();
    expect(screen.getByText("Detail")).toBeInTheDocument();
  });

  it("labels the recording pill and its visibility control", () => {
    render(<RecordingSettings />);
    expect(screen.getByText("Pill")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pill visibility" })).toBeInTheDocument();
  });

  it.each(["never", "always", "when_recording"] as const)("offers visibility option %s", (mode) => {
    render(<RecordingSettings />);
    expect(screen.getByTestId(`select-item-${mode}`)).toBeInTheDocument();
  });

  it("updates the visibility setting", () => {
    render(<RecordingSettings />);
    fireEvent.click(screen.getAllByTestId("select").find((element) => element.getAttribute("data-value") === "when_recording")!);
    expect(mockUpdateSettings).toHaveBeenCalledWith({ pill_indicator_mode: "always" });
  });

  it.each(["compact", "full"] as const)("offers %s pill detail", (detail) => {
    render(<RecordingSettings />);
    openPillSettings();
    expect(screen.getByTestId(`select-item-${detail}`)).toBeInTheDocument();
  });

  it("updates pill detail", () => {
    render(<RecordingSettings />);
    openPillSettings();
    fireEvent.click(screen.getAllByTestId("select").find((element) => element.getAttribute("data-value") === "compact")!);
    expect(mockUpdateSettings).toHaveBeenCalledWith({ pill_indicator_style: "full" });
  });

  it("names the start details Compact, Smart and Expanded, with Smart as the default", () => {
    render(<RecordingSettings />);
    openPillSettings();
    const group = screen.getByRole("group", { name: "Start details" });
    expect(within(group).getAllByRole("button").map((button) => button.textContent)).toEqual(["Compact", "Smart", "Expanded"]);
    expect(within(group).getByRole("button", { name: "Smart" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText(/Expands briefly only when something changed/)).toBeInTheDocument();
  });

  it.each([
    ["Compact", "never"],
    ["Expanded", "always"],
  ] as const)("stores %s as island_start_details=%s", (label, value) => {
    render(<RecordingSettings />);
    openPillSettings();
    fireEvent.click(screen.getByRole("button", { name: label }));
    expect(mockUpdateSettings).toHaveBeenCalledWith({ island_start_details: value });
  });

  it("hides pill settings and start details when the pill is never shown", () => {
    mockSettings.pill_indicator_mode = "never";
    render(<RecordingSettings />);
    expect(screen.queryByRole("button", { name: "Pill settings" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Start details" })).not.toBeInTheDocument();
  });

  it.each(["top-left", "top-center", "top-right", "bottom-left", "bottom-center", "bottom-right"] as const)("offers pill position %s", (position) => {
    render(<RecordingSettings />);
    expect(screen.getByTestId(`select-item-${position}`)).toBeInTheDocument();
  });

  it("reflects the stored pill visibility and position", () => {
    mockSettings = { ...baseSettings, pill_indicator_mode: "always", pill_indicator_position: "top-left" };
    render(<RecordingSettings />);
    expect(screen.getAllByTestId("select").some((element) => element.getAttribute("data-value") === "always")).toBe(true);
    expect(screen.getAllByTestId("select").some((element) => element.getAttribute("data-value") === "top-left")).toBe(true);
  });
});

describe("Recording audio and clipboard behavior", () => {
  beforeEach(() => {
    mockSettings = { ...baseSettings };
    vi.clearAllMocks();
    setupDefaultInvoke();
  });

  it("shows the three exact sound events inside Customize", () => {
    render(<RecordingSettings />);
    openSoundsCustomize();
    expect(screen.getByText("Recording started")).toBeInTheDocument();
    expect(screen.getByText("Transcript ready")).toBeInTheDocument();
    expect(screen.getByText("Paste completed")).toBeInTheDocument();
  });

  it.each([
    ["sound-on-recording", "play_sound_on_recording"],
    ["sound-on-transcription-complete", "play_sound_on_transcription_complete"],
    ["sound-on-paste-success", "play_sound_on_paste_success"],
  ] as const)("updates %s independently", (id, setting) => {
    render(<RecordingSettings />);
    openSoundsCustomize();
    fireEvent.click(screen.getByTestId(`switch-${id}`));
    expect(mockUpdateSettings).toHaveBeenCalledWith({ [setting]: false });
  });

  it.each([
    ["sound-on-recording", "play_sound_on_recording"],
    ["sound-on-transcription-complete", "play_sound_on_transcription_complete"],
    ["sound-on-paste-success", "play_sound_on_paste_success"],
  ] as const)("reflects disabled %s", (id, setting) => {
    mockSettings = { ...baseSettings, [setting]: false };
    render(<RecordingSettings />);
    openSoundsCustomize();
    expect(screen.getByTestId(`switch-${id}`)).toHaveAttribute("aria-checked", "false");
  });

  it("describes clipboard retention and renders its switch", () => {
    render(<RecordingSettings />);
    expect(screen.getByText("Keep in clipboard")).toBeInTheDocument();
    expect(screen.getByText("Also copy it, so you can paste again.")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Keep in clipboard" })).toHaveAttribute("aria-checked", "false");
  });

  it("updates clipboard retention", () => {
    render(<RecordingSettings />);
    fireEvent.click(screen.getByRole("switch", { name: "Keep in clipboard" }));
    expect(mockUpdateSettings).toHaveBeenCalledWith({ keep_transcription_in_clipboard: true });
  });

  it("reflects enabled clipboard retention", () => {
    mockSettings = { ...baseSettings, keep_transcription_in_clipboard: true };
    render(<RecordingSettings />);
    expect(screen.getByRole("switch", { name: "Keep in clipboard" })).toHaveAttribute("aria-checked", "true");
  });

  it("renders safely with null settings", () => {
    mockSettings = null as unknown as typeof baseSettings;
    const { container } = render(<RecordingSettings />);
    expect(container).toBeEmptyDOMElement();
  });

  it("defaults undefined sound settings to enabled", () => {
    mockSettings = { ...baseSettings, play_sound_on_recording: undefined, play_sound_on_transcription_complete: undefined, play_sound_on_paste_success: undefined } as unknown as typeof baseSettings;
    render(<RecordingSettings />);
    openSoundsCustomize();
    for (const id of ["sound-on-recording", "sound-on-transcription-complete", "sound-on-paste-success"])
      expect(screen.getByTestId(`switch-${id}`)).toHaveAttribute("aria-checked", "true");
  });
});

describe("RecordingSettings hotkey editor", () => {
  beforeEach(() => {
    mockSettings = { ...baseSettings };
    vi.clearAllMocks();
    setupDefaultInvoke();
  });

  function edit() {
    fireEvent.click(screen.getByRole("button", { name: "Change" }));
    return screen.getByTestId("hotkey-input");
  }

  function nativeBinding(triggerKind: "isolated_tap" | "modifier_hold", id = "onboarding-primary-hold") {
    const hold = triggerKind === "modifier_hold";
    vi.mocked(invoke).mockImplementation((cmd: string) => {
      if (cmd === "check_recording_shortcut") return Promise.resolve({ ok: true });
      if (cmd === "get_effective_primary_shortcut" || cmd === "set_primary_recording_shortcut") return Promise.resolve({ hotkey: null, mode: hold ? "hold" : "toggle", binding: { id, action: hold ? "hold_to_record" : "toggle_recording", shortcut: "", trigger: hold ? "hold" : "pressed", enabled: true, allow_risky_combo: false, trigger_kind: triggerKind, modifier: { modifier: "control", side: "left" } } });
      return Promise.resolve(undefined);
    });
  }

  it("shows the current combo in view mode", () => {
    render(<RecordingSettings />);
    expect(screen.getByLabelText("Current shortcut: Ctrl+Shift+Space")).toBeInTheDocument();
  });

  it("shows the resolved fallback when no shortcut exists", async () => {
    mockSettings = { ...baseSettings, hotkey: "" };
    render(<RecordingSettings />);
    expect(screen.queryByLabelText("Current shortcut: Not set")).not.toBeInTheDocument();
    expect(await screen.findByLabelText("Current shortcut: Ctrl+Shift+Space")).toBeInTheDocument();
  });

  it("labels the shortcut field and enters capture on Change", () => {
    render(<RecordingSettings />);
    expect(screen.getByText("Shortcut")).toBeInTheDocument();
    edit();
    expect(screen.getByRole("button", { name: "Save" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
  });

  it("Cancel returns to view without saving", () => {
    render(<RecordingSettings />);
    edit();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByTestId("hotkey-input")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Change" })).toBeInTheDocument();
    expect(mockUpdateSettings).not.toHaveBeenCalled();
  });

  it("disables Save until a new shortcut is captured", () => {
    mockSettings = { ...baseSettings, hotkey: "" };
    render(<RecordingSettings />);
    edit();
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("saves a captured combo through the native shortcut and settings", async () => {
    render(<RecordingSettings />);
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-combo"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "combo", value: "Control+Space", mode: "toggle" } });
      expect(mockRefreshSettings).toHaveBeenCalled();
    });
  });

  it("returns to view mode showing the saved combo", async () => {
    const { rerender } = render(<RecordingSettings />);
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-combo"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByTestId("hotkey-input")).not.toBeInTheDocument());
    expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "combo", value: "Control+Space", mode: "toggle" } });
    mockSettings = { ...baseSettings, hotkey: "Control+Space" };
    rerender(<RecordingSettings />);
    expect(screen.getByLabelText("Current shortcut: Ctrl+Space")).toBeInTheDocument();
  });

  it("shows Hold to talk after capturing a bare modifier", () => {
    render(<RecordingSettings />);
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-bare-modifier"));
    expect(screen.getByTestId("switch-hold-to-talk")).toHaveAttribute("aria-checked", "false");
    expect(screen.getByText("Hold to talk (push-to-talk)")).toBeInTheDocument();
  });

  it("replaces a combo with a bare modifier in one command", async () => {
    render(<RecordingSettings />);
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-bare-modifier"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "bare_modifier", value: "control:left", mode: "toggle" } }));
    expect(invoke).not.toHaveBeenCalledWith("update_shortcut_settings", expect.anything());
    expect(mockUpdateSettings).not.toHaveBeenCalledWith({ hotkey: "" });
  });

  it.each([[false, "toggle"], [true, "hold"]] as const)("persists bare modifier with hold=%s", async (hold, mode) => {
    render(<RecordingSettings />);
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("get_effective_primary_shortcut"));
    await act(async () => undefined);
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-bare-modifier"));
    if (hold) fireEvent.click(screen.getByTestId("switch-hold-to-talk"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "bare_modifier", value: "control:left", mode } }));
  });

  it("uses one backend command for an existing native primary", async () => {
    nativeBinding("modifier_hold", "existing-primary");
    mockSettings = { ...baseSettings, hotkey: "" };
    render(<RecordingSettings />);
    await screen.findByLabelText("Current shortcut: Hold Left Control to talk");
    edit();
    fireEvent.click(screen.getByTestId("mock-trigger-bare-modifier"));
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(invoke).toHaveBeenCalledWith("set_primary_recording_shortcut", { request: { kind: "bare_modifier", value: "control:left", mode: "hold" } }));
  });

  it.each([
    ["isolated_tap", "Tap Left Control to toggle"],
    ["modifier_hold", "Hold Left Control to talk"],
  ] as const)("displays %s native binding", async (kind, label) => {
    mockSettings = { ...baseSettings, hotkey: "" };
    nativeBinding(kind);
    render(<RecordingSettings />);
    expect(await screen.findByLabelText(`Current shortcut: ${label}`)).toBeInTheDocument();
  });
});

describe("Recording screen structure", () => {
  beforeEach(() => {
    mockSettings = { ...baseSettings };
    vi.clearAllMocks();
    setupDefaultInvoke();
  });

  it("shows the Recording heading", () => {
    render(<RecordingSettings />);
    expect(screen.getByRole("heading", { name: "Recording", level: 1 })).toBeInTheDocument();
  });

  it("separates shortcut capture from transcript handling", () => {
    render(<RecordingSettings />);
    expect(screen.getByText("Shortcut")).toBeInTheDocument();
    expect(screen.getByText("Paste automatically")).toBeInTheDocument();
  });

  it("renders microphone selection", () => {
    render(<RecordingSettings />);
    expect(screen.getByTestId("microphone-selection")).toBeInTheDocument();
  });

  it("does not show global startup controls", () => {
    render(<RecordingSettings />);
    expect(screen.queryByText("Launch at Startup")).not.toBeInTheDocument();
  });
});
