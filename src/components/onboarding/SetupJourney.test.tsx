import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, it, vi } from "vitest";
import { OnboardingDesktop } from "@/components/onboarding/OnboardingDesktop";
import type { TryAllowance } from "@/components/onboarding/useFirstDictation";
import { SettingsProvider, useSettings } from "@/contexts/SettingsContext";
import { useModelManagement } from "@/hooks/useModelManagement";

function Setup() {
  const { settings } = useSettings();
  const models = useModelManagement({ showToasts: false });
  return settings && <OnboardingDesktop modelManagement={models} onComplete={vi.fn()} />;
}

beforeEach(() => localStorage.clear());

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

function launch(baseReady = false) {
  const user = userEvent.setup();
  const settings = {
    hotkey: "Alt+Space", recording_mode: "toggle", onboarding_completed: false,
    speech_language: "en", current_model: baseReady ? "base.en" : "", current_model_engine: "whisper",
  };
  const base = {
    name: "base.en", display_name: "Base (English)", engine: "whisper", kind: "local",
    recommended: false, downloaded: baseReady, requires_setup: false,
  };
  const large = { ...base, name: "large-v3", display_name: "Large v3", recommended: true, downloaded: false };
  const downloads: string[] = [];
  const unexpected: string[] = [];
  const allowance = vi.fn<() => TryAllowance | Promise<TryAllowance>>(() => ({ kind: "tries", left: 1 }));
  const start = vi.fn(async () => ({ id: "00000000000000aa", left: 0 }));
  const stop = vi.fn(async (_payload: unknown) => ({ heard: "", cleaned: null }));
  const cancel = vi.fn();
  mockIPC((command, payload) => {
    switch (command) {
      case "get_settings": return { ...settings };
      case "save_settings": Object.assign(settings, (payload as { settings: typeof settings }).settings); return null;
      case "get_model_status": return { models: [{ ...base }, { ...large }] };
      case "download_model": downloads.push((payload as { modelName: string }).modelName); return null;
      case "apply_dictation_place": return { peer: null, failed: null, cloud: false, model: settings.current_model, engine: settings.current_model_engine };
      case "get_microphone_permission_status": return "granted";
      case "check_accessibility_permission": return false;
      case "start_microphone_test": return "meter";
      case "get_shortcut_settings": return { bindings: [] };
      case "get_effective_primary_shortcut": return { hotkey: settings.hotkey, mode: "toggle" };
      case "get_onboarding_try": return allowance();
      case "start_onboarding_try": return start();
      case "stop_onboarding_try": return stop(payload);
      case "cancel_onboarding_try": return cancel(payload);
      case "get_telemetry_status": return { enabled: false, consent_required: false };
      case "get_ai_settings": return { enabled: false, polishReady: false };
      case "get_enhancement_options": return { preset: "PersonalDictation" };
      case "get_local_light_status": return { supported: false, platform: null, enabled: false, published: false, state: { state: "unsupported" }, download_size: 0, model_size: 0, installed_size: 0 };
      case "list_ai_providers":
        return ["claude-code", "openai"].map((id) => ({ id, label: id, status: "production" }));
      case "probe_agent_cli":
        return { state: "missing", reasoningLevels: [], supportsFastMode: false };
      case "update_ai_settings":
      case "update_enhancement_options":
        return null;
      case "keyring_has":
      case "keyring_get":
        return null;
      case "get_audio_devices":
        return [];
      case "get_current_audio_device":
        return "Built-in Microphone";
      case "check_recording_shortcut":
        return { ok: true };
      case "set_primary_recording_shortcut":
        return { binding: null, hotkey: settings.hotkey, mode: "toggle" };
      case "set_hotkey_capture":
      case "set_audio_device":
      case "get_active_remote_server":
      case "set_active_remote_server":
      case "stop_microphone_test":
      case "arm_onboarding_try":
      case "record_onboarding_completed":
      case "record_observability_event":
        return null;
      default: unexpected.push(command);
    }
  });
  render(<SettingsProvider><Setup /></SettingsProvider>);
  const click = async (name: string | RegExp) => user.click(await screen.findByRole("button", { name }));
  const chooseLocal = async () => {
    await click("Get started");
    await click(/^skip accessibility/i);
    await screen.findByRole("heading", { name: "Choose your voice engine" });
    await click(/^continue/i);
    await screen.findByRole("heading", { name: "Set up your voice" });
    await screen.findByRole("radio", { name: baseReady ? base.display_name : large.display_name, checked: true });
    expect(screen.getAllByRole("radio", { checked: true })).toHaveLength(1);
  };
  const reachTry = async () => {
    await chooseLocal();
    await click("Continue");
    await screen.findByRole("heading", { name: "Your shortcut" });
    await click("Continue");
    await screen.findByRole("heading", { name: "Say your first words" });
  };
  return { base, large, settings, downloads, unexpected, click, chooseLocal, reachTry, allowance, start, stop, cancel };
}

it("offers the first try after an interrupted download is retried and verified", async () => {
  const { large, settings, chooseLocal, click, downloads, unexpected } = launch();
  await chooseLocal();
  expect(downloads).toEqual([]);
  await click("Download and continue");
  await screen.findByRole("heading", { name: "Your shortcut" });
  expect(settings.current_model).toBe(large.name);
  await click("Continue");
  await screen.findByRole("heading", { name: "Almost ready" });
  await act(() => emit("download-progress", { model: large.name, progress: 42 }));
  expect(screen.getByRole("progressbar", { name: /Downloading Large/ })).toHaveAttribute("aria-valuenow", "42");
  await act(() => emit("download-error", { model: large.name, error: "offline" }));
  expect(screen.getByRole("alert")).toHaveTextContent("The connection dropped");
  await click("Retry");
  expect(downloads).toEqual([large.name, large.name]);
  await act(() => emit("model-verifying", { model: large.name }));
  expect(screen.getByText(/Checking Large/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Try it" })).toBeDisabled();
  large.downloaded = true;
  await act(() => emit("model-downloaded", { model: large.name }));
  expect(await screen.findByText("Large v3 is ready")).toBeInTheDocument();
  expect(await screen.findByRole("heading", { name: "Say your first words" })).toBeInTheDocument();
  expect(screen.queryByText(/engine isn’t connected/)).toBeNull();
  expect(unexpected).toEqual([]);
});

it("names the model actually ready when its replacement is still downloading", async () => {
  const { base, large, settings, chooseLocal, click, downloads, unexpected } = launch(true);
  await chooseLocal();
  await click("Choose another model");
  await click("Download Large v3");
  await click("Continue while it downloads");
  expect(downloads).toEqual([large.name]);
  expect(settings.current_model).toBe(base.name);
  expect(screen.queryByText("Large v3 is ready")).toBeNull();
  expect(screen.getByText("Base (English) is ready")).toBeInTheDocument();
  expect(unexpected).toEqual([]);
});

it("keeps the last try stoppable when the initial allowance read returns after charging it", async () => {
  const { reachTry, click, allowance, stop, unexpected } = launch(true);
  const initial = deferred<TryAllowance>();
  const result = deferred<{ heard: string; cleaned: null }>();
  allowance.mockReturnValueOnce(initial.promise);
  stop.mockReturnValueOnce(result.promise);
  await reachTry();
  await click("Or click here to talk");
  await screen.findByText(/Listening…/);
  await act(() => initial.resolve({ kind: "usedUp" }));
  expect(screen.queryByText(/Listening…/)).not.toBeNull();
  await click("Stop and write it down");
  expect(stop).toHaveBeenCalledWith({ id: "00000000000000aa" });
  expect(screen.getByText(/Transcribing…/)).toBeInTheDocument();
  await act(() => result.resolve({ heard: "Example", cleaned: null }));
  expect(await screen.findByText("Example")).toBeInTheDocument();
  await click("Continue");
  expect(await screen.findByRole("heading", { name: "Clean up as you talk" })).toBeInTheDocument();
  expect(unexpected).toEqual([]);
});

it("keeps the last result, but only offers another try after access returns", async () => {
  const { reachTry, click, start, stop, allowance } = launch(true);
  const recheck = deferred<TryAllowance>();
  stop.mockResolvedValueOnce({ heard: "Example", cleaned: null });
  await reachTry();
  await click("Or click here to talk");
  await click("Stop and write it down");
  await screen.findByText("Example");
  await act(() => emit("onboarding-try-key", true));
  expect(start).toHaveBeenCalledTimes(1);
  allowance.mockReturnValueOnce(recheck.promise);
  await click("Try again");
  expect(screen.getByText("Your first tries are used up")).toBeInTheDocument();
  await act(() => emit("onboarding-try-key", true));
  expect(start).toHaveBeenCalledTimes(1);
  await act(() => recheck.resolve({ kind: "access" }));
  await click("Or click here to talk");
  expect(start).toHaveBeenCalledTimes(2);
});

it.each([false, true])("guards a rejected first start until the allowance recheck settles (blur: %s)", async (blur) => {
  const { reachTry, start, allowance } = launch(true);
  const initial = deferred<TryAllowance>();
  const recheck = deferred<TryAllowance>();
  const reply = deferred<void>();
  allowance.mockReturnValueOnce(initial.promise).mockReturnValueOnce(recheck.promise);
  start.mockImplementationOnce(async () => {
    await reply.promise;
    throw new Error("Not started");
  });
  await reachTry();
  await act(() => emit("onboarding-try-key", true));
  if (blur) fireEvent.blur(window);
  await act(() => reply.resolve());
  if (blur) fireEvent.focus(window);
  await act(() => initial.resolve({ kind: "usedUp" }));
  expect(screen.queryByRole("button", { name: "Or click here to talk" })).toBeNull();
  await act(() => emit("onboarding-try-key", true));
  expect(start).toHaveBeenCalledTimes(1);
  await act(() => recheck.resolve({ kind: "usedUp" }));
  expect(screen.getByText("Your first tries are used up")).toBeInTheDocument();
});

it.each(["rejects", "times out"])("allows recovery if a rejected start's recheck %s", async (outcome) => {
  const { reachTry, start, allowance, click } = launch(true);
  await reachTry();
  start.mockRejectedValueOnce("Could not start the microphone");
  const recheck = deferred<TryAllowance>();
  if (outcome === "rejects") allowance.mockRejectedValueOnce(new Error("Unavailable"));
  else allowance.mockReturnValueOnce(recheck.promise);
  vi.useFakeTimers();
  try {
    await act(() => emit("onboarding-try-key", true));
    await act(() => vi.advanceTimersByTimeAsync(5000));
  } finally {
    vi.useRealTimers();
  }
  expect(screen.getByRole("alert")).toHaveTextContent("Could not start the microphone");
  await click("Try again");
  expect(start).toHaveBeenCalledTimes(2);
  await act(() => recheck.resolve({ kind: "access" }));
  fireEvent.blur(window);
  expect(screen.getByText("Your first tries are used up")).toBeInTheDocument();
});

it.each(["last", "earlier", "failed"])("awaits a blurred start across Skip and Back: %s", async (outcome) => {
  const { reachTry, click, start, stop, cancel, allowance } = launch(true);
  const reply = deferred<void>();
  start.mockImplementationOnce(async () => {
    await reply.promise;
    if (outcome === "failed") throw new Error("Not started");
    return { id: "00000000000000bb", left: outcome === "last" ? 0 : 1 };
  });
  await reachTry();
  allowance.mockReturnValue(deferred<TryAllowance>().promise);
  await act(() => emit("onboarding-try-key", true));
  fireEvent.blur(window);
  fireEvent.focus(window);
  expect(screen.queryAllByText(/try again/i)).toHaveLength(0);
  await act(() => emit("onboarding-try-key", true));
  await click("Back");
  await screen.findByRole("heading", { name: "Your shortcut" });
  await click("Continue");
  await screen.findByText("Checking…");
  expect(screen.getByRole("button", { name: "Finish later" })).toBeEnabled();
  expect(screen.queryByRole("button", { name: "Or click here to talk" })).toBeNull();
  await act(() => emit("onboarding-try-key", true));
  expect(start).toHaveBeenCalledTimes(1);
  await act(() => reply.resolve());
  if (outcome !== "failed") expect(cancel).toHaveBeenCalledWith({ id: "00000000000000bb" });
  expect(stop).not.toHaveBeenCalled();
  if (outcome === "last") {
    expect(screen.getByText("Your first tries are used up")).toBeInTheDocument();
    await act(() => emit("onboarding-try-key", true));
    expect(start).toHaveBeenCalledTimes(1);
  } else {
    await click("Or click here to talk");
    expect(start).toHaveBeenCalledTimes(2);
  }
});

it.each([
  ["silence", "Voicetypr didn’t hear any words."],
  ["failure", "Voicetypr could not transcribe that."],
  ["blur", "The try stopped because the Voicetypr window lost focus."],
  ["cancel", "This Mac has had its first tries."],
])("explains the end of the last try without offering another start: %s", async (outcome, reason) => {
  const { reachTry, click, start, stop, cancel, allowance, unexpected } = launch(true);
  const initial = deferred<TryAllowance>();
  allowance.mockReturnValueOnce(initial.promise);
  await reachTry();
  await click("Or click here to talk");
  await screen.findByText(/Listening…/);
  if (outcome === "blur") {
    fireEvent.blur(window);
  } else if (outcome === "cancel") {
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(cancel).toHaveBeenCalledWith({ id: "00000000000000aa" });
  } else {
    if (outcome === "failure") stop.mockRejectedValue("Voicetypr could not transcribe that. Try again.");
    await act(() => emit("onboarding-try-capped", "00000000000000aa"));
  }
  await act(() => initial.resolve({ kind: "tries", left: 1 }));
  expect(screen.queryAllByText(/try again/i)).toHaveLength(0);
  expect(screen.getByText("Your first tries are used up")).toBeInTheDocument();
  expect(screen.getByText(reason)).toBeInTheDocument();
  await act(() => emit("onboarding-try-key", true));
  expect(start).toHaveBeenCalledTimes(1);
  await click("Continue");
  expect(await screen.findByRole("heading", { name: "Clean up as you talk" })).toBeInTheDocument();
  expect(unexpected).toEqual([]);
});
