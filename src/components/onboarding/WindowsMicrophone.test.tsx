import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { OnboardingDesktop } from "@/components/onboarding/OnboardingDesktop";
import { SetupStep } from "@/components/onboarding/SetupStep";
import type { OnboardingDesktopProps, PermissionStatus } from "@/components/onboarding/onboardingTypes";
import { rememberResumeStep } from "@/components/onboarding/setupSteps";
import { SettingsProvider } from "@/contexts/SettingsContext";
import { createDownloadProgressStore } from "@/lib/download-progress-store";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  levelAck: undefined as Promise<void> | undefined,
  handlers: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock("@/lib/platform", () => ({ isMacOS: false, isWindows: true }));
vi.mock("@/lib/observability", () => ({ recordEvent: vi.fn() }));
vi.mock("@/components/sections/ReportProblemSection", () => ({ ReportProblemSection: () => null }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    mocks.handlers.set(name, handler);
    if (name === "microphone-test-level" && mocks.levelAck) await mocks.levelAck;
    return () => { if (mocks.handlers.get(name) === handler) mocks.handlers.delete(name); };
  },
}));

function setup() {
  rememberResumeStep("permissions");
  const modelManagement: OnboardingDesktopProps["modelManagement"] = {
    models: {}, modelOrder: [], downloadProgress: {}, verifyingModels: new Set(), isLoading: false,
    progressStore: createDownloadProgressStore(), downloadPhases: {}, downloadErrors: {}, sortedModels: [],
    loadModels: vi.fn(), downloadModel: vi.fn(), cancelDownload: vi.fn(), deleteModel: vi.fn(), repairModel: vi.fn(),
  };
  const complete = vi.fn();
  const view = render(
    <SettingsProvider>
      <OnboardingDesktop modelManagement={modelManagement} onComplete={complete} />
    </SettingsProvider>,
  );
  return { ...view, complete };
}

function step(status: PermissionStatus = "granted") {
  return (
    <SettingsProvider>
      <SetupStep
        part="permissions" caps={[]} holdToTalk={false} onHoldToTalkChange={vi.fn()}
        permissions={{ microphone: { status }, accessibility: { status: "granted" } }}
        isRequestingPermission={null} onRequest={vi.fn()} editor={null}
        onChangeShortcut={vi.fn()} onSkipAccessibility={vi.fn()} onNext={vi.fn()}
        nextDisabled={false} saving={false}
      />
    </SettingsProvider>
  );
}

async function choose(user: ReturnType<typeof userEvent.setup>, name: string) {
  const picker = await screen.findByRole("combobox");
  await waitFor(() => expect(picker).toBeEnabled());
  await user.click(picker);
  await user.click(screen.getByRole("option", { name }));
}

const native = {
  readSettings: vi.fn(),
  permission: vi.fn(),
  list: vi.fn(),
  open: vi.fn(),
  save: vi.fn(),
  selected: null as string | null,
  unexpected: [] as string[],
};

function snapshot(...names: string[]) {
  const options = ["default", ...names].map((name) => ({
    id: `microphone_${name}`, label: name === "default" ? "System default" : name,
    disabled: false, checked: name === (native.selected ?? "default"),
  }));
  if (native.selected && !names.includes(native.selected)) {
    options.push({ id: `microphone_${native.selected}`, label: `${native.selected} (not connected)`, disabled: true, checked: true });
  }
  return { mic: { current: "Microphone", options } };
}

beforeEach(() => {
  localStorage.clear();
  mocks.handlers.clear();
  mocks.levelAck = undefined;
  let session = 0;
  native.selected = null;
  native.readSettings.mockReset().mockImplementation(() => ({
    onboarding_completed: false, selected_microphone: native.selected, hotkey: "Control+Space",
  }));
  native.permission.mockReset().mockResolvedValue("granted");
  native.open.mockReset().mockImplementation(() => String(++session));
  native.list.mockReset().mockImplementation(() => snapshot("Desk", "USB_input"));
  native.save.mockReset().mockResolvedValue(undefined);
  mocks.invoke.mockReset().mockImplementation(async (command: string, args: { deviceName: string | null }) => {
    switch (command) {
      case "get_settings": return native.readSettings();
      case "save_settings":
      case "open_microphone_settings":
      case "get_ai_settings":
      case "get_local_light_status":
      case "get_telemetry_status":
      case "get_active_remote_server": return null;
      case "get_enhancement_options": return { preset: "PersonalDictation" };
      case "check_accessibility_permission": return true;
      case "get_microphone_permission_status": return native.permission();
      case "get_audio_devices": return [];
      case "get_current_audio_device": throw new Error("Onboarding incomplete");
      case "island_quick_options": return native.list();
      case "set_audio_device":
        await native.save();
        native.selected = args.deviceName;
        return;
      case "start_microphone_test": return native.open(args.deviceName);
      case "stop_microphone_test": return;
      default:
        native.unexpected.push(command);
        throw new Error(`Unexpected command: ${command}`);
    }
  });
});

afterEach(() => {
  expect(native.unexpected.splice(0)).toEqual([]);
});

it("lists real microphone choices during incomplete Windows setup", async () => {
  const user = userEvent.setup();
  render(step());
  await act(async () => {});
  await user.click(screen.getByRole("combobox"));
  expect(screen.getAllByRole("option").map((item) => item.textContent)).toEqual(["Default", "Desk", "USB_input"]);
  expect(mocks.invoke).not.toHaveBeenCalledWith("get_audio_devices");
  expect(mocks.invoke).not.toHaveBeenCalledWith("get_current_audio_device");
});

it("waits for saved settings on resume and retries a failed read without testing Default", async () => {
  const user = userEvent.setup();
  let fail!: () => void;
  native.selected = "USB_input";
  native.readSettings.mockReturnValueOnce(new Promise((_, reject) => { fail = () => reject(new Error("Unavailable")); }));
  setup();
  await act(async () => {});
  expect(native.permission).toHaveBeenCalledOnce();
  expect(native.open).not.toHaveBeenCalled();
  expect(native.list).not.toHaveBeenCalled();
  await act(async () => fail());
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.getByRole("button", { name: "Skip for now" })).toBeEnabled();
  expect(screen.getByRole("button", { name: "Finish later" })).toBeEnabled();
  expect(native.open).not.toHaveBeenCalled();
  expect(native.list).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText("Say something, for example “hello”")).toBeVisible();
  expect(native.open.mock.calls).toEqual([["USB_input"]]);
  expect(screen.getByRole("combobox")).toHaveTextContent("USB_input");
});

it.each(["checking", "denied", "restricted", "not_determined", "error"] as const)(
  "does not enumerate or open the microphone while permission is %s",
  async (status) => {
    render(step(status));
    await act(async () => {});
    expect(mocks.invoke.mock.calls.map(([command]) => command)).toEqual(["get_settings"]);
  },
);

it("keeps a newer Windows denial authoritative when an earlier grant arrives late", async () => {
  let grant!: (value: string) => void;
  native.permission.mockReturnValueOnce(new Promise<string>((resolve) => { grant = resolve; })).mockResolvedValue("denied");
  const user = userEvent.setup();
  setup();
  await screen.findByRole("button", { name: "Checking…" });
  await act(async () => { fireEvent.focus(window); });
  expect(native.permission).toHaveBeenCalledTimes(2);
  expect(screen.getByRole("button", { name: "Open microphone settings" })).toBeEnabled();
  await act(async () => grant("granted"));
  expect(native.list).not.toHaveBeenCalled();
  expect(native.open).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Open microphone settings" }));
  expect(mocks.invoke).toHaveBeenCalledWith("open_microphone_settings");
  await user.click(screen.getByRole("button", { name: "Skip for now" }));
  expect(await screen.findByRole("heading", { name: "Choose your voice engine" })).toBeInTheDocument();
});

it("stops on a denial and waits for the current check when focus returns", async () => {
  setup();
  await screen.findByRole("combobox");
  expect(await screen.findByText("Say something, for example “hello”")).toBeVisible();
  let grant!: (value: string) => void;
  native.permission.mockReturnValueOnce(new Promise<string>((resolve) => { grant = resolve; }));
  await act(async () => { fireEvent.focus(window); });
  expect(screen.queryByRole("meter")).toBeNull();
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "1" });
  act(() => mocks.handlers.get("microphone-denied")?.({ payload: null }));
  await act(async () => grant("granted"));
  expect(screen.queryByRole("meter")).toBeNull();
  expect(native.open).toHaveBeenCalledTimes(1);
  expect(native.list).toHaveBeenCalledTimes(1);
});

it("rechecks a bare grant event rather than overriding a newer Windows denial", async () => {
  native.permission.mockResolvedValue("denied");
  setup();
  await screen.findByRole("button", { name: "Open microphone settings" });
  await act(async () => mocks.handlers.get("microphone-granted")?.({ payload: null }));
  expect(native.permission).toHaveBeenCalledTimes(2);
  expect(native.open).not.toHaveBeenCalled();
  expect(native.list).not.toHaveBeenCalled();
});

it("offers Retry and Windows settings when the default microphone cannot open", async () => {
  native.list.mockReturnValueOnce(snapshot());
  native.open.mockRejectedValueOnce(new Error("No input"));
  const user = userEvent.setup();
  setup();
  expect(await screen.findByText("Could not open this microphone")).toBeInTheDocument();
  expect(screen.getByText("Only the system default is listed.")).toBeInTheDocument();
  expect(screen.queryByText(/try another microphone/i)).toBeNull();
  expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "0");
  await user.click(screen.getByRole("button", { name: "Open microphone settings" }));
  expect(mocks.invoke).toHaveBeenCalledWith("open_microphone_settings");
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(native.open).toHaveBeenNthCalledWith(2, null);
  expect(screen.queryByText(/We can hear you/)).toBeNull();
  await user.click(screen.getByRole("combobox"));
  expect(screen.getByRole("option", { name: "Desk" })).toBeInTheDocument();
  expect(native.save).not.toHaveBeenCalled();
});

it.each([[], ["Desk", "USB_input"]])("doesn't offer a disconnected saved microphone as an active input (%#)", async (...names) => {
  native.selected = "Away";
  native.list.mockReturnValueOnce(snapshot(...names));
  native.open.mockRejectedValueOnce(new Error("No input"));
  const user = userEvent.setup();
  setup();
  expect(await screen.findByText("The saved microphone isn’t connected.")).toBeInTheDocument();
  expect(screen.getByRole("combobox")).toHaveTextContent("Away");
  expect(screen.queryByText(/using default/i)).toBeNull();
  await user.click(screen.getByRole("combobox"));
  expect(screen.getAllByRole("option").map((item) => item.textContent)).toEqual(["Default", ...names]);
  await user.keyboard("{Escape}");
  native.list.mockReturnValueOnce(snapshot("Away"));
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(screen.queryByText(/isn’t connected/)).toBeNull();
  expect(native.open).toHaveBeenLastCalledWith("Away");
  expect(native.save).not.toHaveBeenCalled();
});

it("keeps a saved choice when enumeration fails and allows a return to default", async () => {
  native.selected = "Desk";
  native.list.mockRejectedValueOnce(new Error("List unavailable"));
  const user = userEvent.setup();
  setup();
  expect(await screen.findByRole("alert")).toHaveTextContent("Couldn’t load microphones.");
  expect(screen.getByRole("combobox")).toHaveTextContent(/^Desk$/);
  expect(screen.queryByText(/not connected|isn’t connected/)).toBeNull();
  await user.click(screen.getByRole("button", { name: "Retry" }));
  await user.click(screen.getByRole("combobox"));
  await user.click(screen.getByRole("option", { name: "Default" }));
  expect(mocks.invoke).toHaveBeenCalledWith("set_audio_device", { deviceName: null });
  expect(native.open).toHaveBeenLastCalledWith(null);
});

it("keeps testing the previous selection after save failure and retries the choice", async () => {
  native.save.mockRejectedValueOnce(new Error("Save failed"));
  const user = userEvent.setup();
  setup();
  await choose(user, "Desk");
  expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t save the microphone.");
  expect(screen.getByRole("combobox", { expanded: false })).toHaveTextContent("Default");
  expect(native.open).toHaveBeenCalledTimes(1);
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(screen.queryByRole("alert")).toBeNull();
  expect(await screen.findByText("Say something, for example “hello”")).toBeVisible();
  expect(screen.getByRole("combobox", { expanded: false })).toHaveTextContent("Desk");
  expect(native.open).toHaveBeenLastCalledWith("Desk");
});

it("preserves failed selection recovery across focus and rechecks the input after a hot unplug", async () => {
  let fail!: () => void;
  native.save.mockReturnValueOnce(new Promise((_, reject) => { fail = () => reject(new Error("Unavailable")); }));
  const user = userEvent.setup();
  setup();
  await choose(user, "USB_input");
  await act(async () => { fireEvent.focus(window); });
  await act(async () => fail());
  expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t save the microphone.");
  native.list.mockImplementation(() => snapshot("Desk"));
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(native.selected).toBe("USB_input");
  expect(await screen.findByText("The saved microphone isn’t connected.")).toBeInTheDocument();
  expect(native.save).toHaveBeenCalledTimes(2);
});

it("removes unplugged choices on a watcher update without writing a new preference", async () => {
  const user = userEvent.setup();
  setup();
  const picker = await screen.findByRole("combobox");
  await waitFor(() => expect(picker).toBeEnabled());
  await user.click(picker);
  expect(screen.getByRole("option", { name: "USB_input" })).toBeInTheDocument();
  native.list.mockImplementation(() => snapshot("Desk"));
  await act(async () => mocks.handlers.get("audio-devices-updated")?.({ payload: ["Desk"] }));
  expect(screen.queryByRole("option", { name: "USB_input" })).toBeNull();
  expect(screen.getByRole("option", { name: "Desk" })).toBeInTheDocument();
  expect(native.save).not.toHaveBeenCalled();
});

it("adopts the native choice if only the post-save tray update failed", async () => {
  native.save.mockImplementationOnce(async () => {
    native.selected = "Desk";
    throw new Error("Tray unavailable");
  });
  const user = userEvent.setup();
  setup();
  await choose(user, "Desk");
  expect(screen.queryByRole("alert")).toBeNull();
  expect(native.open).toHaveBeenLastCalledWith("Desk");
  expect(native.save).toHaveBeenCalledTimes(1);
});

it("clears readings on hide and ignores a late device list after reopening", async () => {
  let finish!: (value: ReturnType<typeof snapshot>) => void;
  native.list.mockReturnValueOnce(new Promise<ReturnType<typeof snapshot>>((resolve) => { finish = resolve; }));
  const user = userEvent.setup();
  const view = setup();
  await screen.findByRole("meter");
  expect(await screen.findByText("Say something, for example “hello”")).toBeVisible();
  act(() => mocks.handlers.get("microphone-test-level")?.({ payload: { session_id: "1", level: 0.1 } }));
  expect(screen.getByText("We can hear you")).toBeInTheDocument();
  act(() => mocks.handlers.get("main-window-visibility-changed")?.({ payload: false }));
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "1" });
  expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "0");
  await act(async () => mocks.handlers.get("main-window-visibility-changed")?.({ payload: true }));
  await act(async () => finish(snapshot("Old")));
  expect(screen.queryByText("We can hear you")).toBeNull();
  expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "0");
  await user.click(screen.getByRole("combobox"));
  expect(screen.queryByRole("option", { name: "Old" })).toBeNull();
  expect(screen.getByRole("option", { name: "Desk" })).toBeInTheDocument();
  view.unmount();
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "2" });
});

it("saves the full input ID and stops the previous session, including Skip and Back", async () => {
  const user = userEvent.setup();
  setup();
  await choose(user, "USB_input");
  expect(mocks.invoke).toHaveBeenCalledWith("set_audio_device", { deviceName: "USB_input" });
  expect(native.list).toHaveBeenCalledTimes(2);
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "1" });
  expect(native.open).toHaveBeenLastCalledWith("USB_input");
  const level = (id: string, ended = false) => act(() => mocks.handlers.get("microphone-test-level")?.({
    payload: { session_id: id, level: 0.1, ended, failed: ended },
  }));
  level("1");
  expect(screen.getByRole("meter")).toHaveAttribute("aria-valuenow", "0");
  level("2");
  expect(screen.getByText("We can hear you")).toBeInTheDocument();
  level("2", true);
  level("2");
  expect(screen.queryByText("We can hear you")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Skip for now" }));
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "2" });
  let grant!: (value: string) => void;
  native.permission.mockReturnValueOnce(new Promise<string>((resolve) => { grant = resolve; }));
  await user.click(screen.getByRole("button", { name: "Back" }));
  expect(native.open).toHaveBeenCalledTimes(2);
  expect(native.list).toHaveBeenCalledTimes(2);
  await act(async () => grant("granted"));
  expect(screen.getByRole("combobox")).toHaveTextContent("USB_input");
  expect(native.open).toHaveBeenNthCalledWith(3, "USB_input");
  expect(native.save).toHaveBeenCalledTimes(1);
  expect(mocks.invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
});

it("includes a pending choice in the Finish later snapshot", async () => {
  let finish!: () => void;
  native.save.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
  const user = userEvent.setup();
  const { complete } = setup();
  await choose(user, "Desk");
  await user.click(screen.getByRole("button", { name: "Finish later" }));
  expect(mocks.invoke).not.toHaveBeenCalledWith("save_settings", expect.anything());
  await act(async () => finish());
  await waitFor(() => expect(complete).toHaveBeenCalledWith("history"));
  expect(mocks.invoke).toHaveBeenCalledWith("save_settings", expect.objectContaining({
    settings: expect.objectContaining({ selected_microphone: "Desk", onboarding_completed: true }),
  }));
});

it("waits for the current list before testing a saved input, including after an unplug", async () => {
  native.selected = "USB_input";
  let answer!: (value: ReturnType<typeof snapshot>) => void;
  native.list.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
  native.list.mockReturnValueOnce(snapshot("Desk"));
  const user = userEvent.setup();
  setup();
  await waitFor(() => expect(native.list).toHaveBeenCalledOnce());
  expect(native.open).not.toHaveBeenCalled();
  expect(screen.queryByRole("meter")).toBeNull();
  await act(async () => mocks.handlers.get("audio-devices-updated")?.({ payload: ["Desk"] }));
  await act(async () => answer(snapshot("Desk", "USB_input")));
  expect(screen.getByText("The saved microphone isn’t connected.")).toBeVisible();
  expect(screen.queryByRole("meter")).toBeNull();
  expect(native.open).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Retry" }));
  expect(native.open).toHaveBeenCalledExactlyOnceWith("USB_input");
  expect(native.save).not.toHaveBeenCalled();
});

it("retires an unplugged input's delayed start without opening it again", async () => {
  native.selected = "USB_input";
  let opened!: (id: string) => void;
  native.open.mockReturnValueOnce(new Promise((resolve) => { opened = resolve; }));
  setup();
  await waitFor(() => expect(native.open).toHaveBeenCalledExactlyOnceWith("USB_input"));
  native.list.mockReturnValueOnce(snapshot("Desk"));
  await act(async () => mocks.handlers.get("audio-devices-updated")?.({ payload: ["Desk"] }));
  await act(async () => opened("stale"));
  expect(mocks.invoke).toHaveBeenCalledWith("stop_microphone_test", { sessionId: "stale" });
  expect(native.open).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("meter")).toBeNull();
  await choose(userEvent.setup(), "Default");
  expect(native.open).toHaveBeenLastCalledWith(null);
});

it("never tests a saved input when the list fails", async () => {
  native.selected = "USB_input";
  native.list.mockRejectedValueOnce(new Error("Unavailable"));
  setup();
  expect(await screen.findByRole("alert")).toHaveTextContent("Couldn’t load microphones.");
  expect(native.open).not.toHaveBeenCalled();
  expect(screen.queryByRole("meter")).toBeNull();
});

it("requires a new list for a name reselected while the intervening list is pending", async () => {
  native.selected = "USB_input";
  setup();
  await screen.findByText("Say something, for example “hello”");
  expect(native.open).toHaveBeenCalledExactlyOnceWith("USB_input");
  native.list.mockReturnValueOnce(new Promise(() => {}));
  native.list.mockReturnValueOnce(new Promise(() => {}));
  native.selected = "Desk";
  await act(async () => mocks.handlers.get("settings-changed")?.({ payload: null }));
  await waitFor(() => expect(native.list).toHaveBeenCalledTimes(2));
  native.selected = "USB_input";
  await act(async () => mocks.handlers.get("settings-changed")?.({ payload: null }));
  await waitFor(() => expect(native.list).toHaveBeenCalledTimes(3));
  expect(native.open).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("meter")).toBeNull();
});

it.each(["audio-devices-updated", "microphone-denied", "main-window-visibility-changed"])(
  "does not open a saved input if %s arrives before the level listener is ready",
  async (event) => {
    native.selected = "USB_input";
    let acknowledge!: () => void;
    mocks.levelAck = new Promise<void>((resolve) => { acknowledge = resolve; });
    setup();
    await waitFor(() => expect(mocks.handlers.has("microphone-test-level")).toBe(true));
    expect(native.open).not.toHaveBeenCalled();
    native.list.mockReturnValueOnce(snapshot("Desk"));
    await act(async () => {
      mocks.handlers.get(event)?.({ payload: event === "audio-devices-updated" ? ["Desk"] : false });
      acknowledge();
    });
    expect(native.open).not.toHaveBeenCalled();
    expect(screen.queryByRole("meter")).toBeNull();
  },
);

it("keeps a saved input named default separate from the system default and never substitutes it", async () => {
  native.selected = "default";
  native.list.mockImplementation(() => ({ mic: { current: native.selected ?? "Studio", options: [
    { id: "microphone_default", label: "System default (Studio)", disabled: false, checked: native.selected === null },
    { id: "microphone_Studio", label: "Studio", disabled: false, checked: native.selected === "Studio" },
    { id: "microphone:default", label: "default", disabled: false, checked: native.selected === "default" },
  ] } }));
  const user = userEvent.setup();
  setup();
  await screen.findByText("Say something, for example “hello”");
  expect(native.open).toHaveBeenCalledExactlyOnceWith("default");
  expect(native.save).not.toHaveBeenCalled();
  await choose(user, "Default (Studio)");
  await waitFor(() => expect(native.open).toHaveBeenLastCalledWith(null));
  expect(native.selected).toBeNull();
  await choose(user, "default");
  await waitFor(() => expect(native.open.mock.calls).toEqual([["default"], [null], ["default"]]));
  expect(native.selected).toBe("default");
  await choose(user, "Studio");
  await waitFor(() => expect(native.open).toHaveBeenLastCalledWith("Studio"));
  expect(native.selected).toBe("Studio");
});
