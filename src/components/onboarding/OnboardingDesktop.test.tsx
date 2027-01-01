import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, expect, it, vi } from "vitest";
import { OnboardingDesktop } from "@/components/onboarding/OnboardingDesktop";
import { rememberResumeStep, setupLeftForLater } from "@/components/onboarding/setupSteps";
import { SettingsProvider, useSettings } from "@/contexts/SettingsContext";
import { useModelManagement } from "@/hooks/useModelManagement";
import type { LicenseStatus, TrialStartError } from "@/types";
import type { ScreenId } from "@/components/navigation";

vi.mock("@/lib/platform", () => ({ isMacOS: true, isWindows: false, isLinux: false }));
vi.mock("@/components/sections/ReportProblemSection", () => ({ ReportProblemSection: ({ initialMessage }: { initialMessage?: string }) => <textarea aria-label="Report message" defaultValue={initialMessage} /> }));
const shellOpen = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/plugin-shell", () => ({ open: shellOpen }));

type User = ReturnType<typeof userEvent.setup>;
type ModelWire = Record<string, unknown> & { name: string; downloaded: boolean; requires_setup: boolean };

const model = (name: string, display: string, engine: string, downloaded: boolean, extra: Record<string, unknown> = {}): ModelWire => ({
  name,
  display_name: display,
  size: 500 * 1024 * 1024,
  url: "",
  sha256: "",
  downloaded,
  speed_score: 8,
  accuracy_score: 8,
  recommended: name === "parakeet-v3",
  engine,
  kind: "local",
  requires_setup: false,
  supported_languages: ["en", "es", "fr", "de"],
  ...extra,
});

function Setup({ complete, onOpenAnyway, licenseStatus, licenseCheckFailed, onStartTrial, onActivateLicense, onRecheckLicense }: {
  complete: (screen?: ScreenId) => void;
  onOpenAnyway?: () => void;
  licenseStatus?: LicenseStatus | null;
  licenseCheckFailed?: boolean;
  onStartTrial?: (name: string, email: string) => Promise<TrialStartError | null>;
  onActivateLicense?: (key: string) => Promise<string | null>;
  onRecheckLicense?: () => Promise<void>;
}) {
  const { settings } = useSettings();
  const models = useModelManagement({ showToasts: false });
  if (!settings) return null;
  return (
    <OnboardingDesktop
      modelManagement={models}
      licenseStatus={licenseStatus}
      licenseCheckFailed={licenseCheckFailed}
      onComplete={complete}
      onOpenAnyway={onOpenAnyway}
      onStartTrial={onStartTrial}
      onActivateLicense={onActivateLicense}
      onRecheckLicense={onRecheckLicense}
    />
  );
}

function launch(options: {
  localReady?: boolean;
  recordingMode?: string;
  micGranted?: boolean;
  accessibilityGranted?: boolean;
  licenseStatus?: LicenseStatus | null;
  licenseCheckFailed?: boolean;
  remote?: boolean;
  failCompletionSave?: boolean;
  onStartTrial?: (name: string, email: string) => Promise<TrialStartError | null>;
  onActivateLicense?: (key: string) => Promise<string | null>;
  onRecheckLicense?: () => Promise<void>;
} = {}) {
  const localReady = options.localReady !== false;
  const settings: Record<string, unknown> = {
    hotkey: "Alt+Space",
    recording_mode: options.recordingMode ?? "toggle",
    onboarding_completed: false,
    speech_language: "en",
    current_model: localReady ? "parakeet-v3" : "",
    current_model_engine: localReady ? "parakeet" : "parakeet",
    selected_microphone: null,
  };
  const voiceModels: Record<string, ModelWire> = {
    "parakeet-v3": model("parakeet-v3", "Parakeet V3", "parakeet", localReady),
    "large-v3": model("large-v3", "Large v3", "whisper", false, { recommended: false }),
    soniox: model("soniox", "Soniox", "soniox", false, { kind: "cloud", requires_setup: true, size: 0 }),
  };
  const ai: Record<string, unknown> = {
    enabled: false,
    provider: "",
    model: "",
    hasApiKey: false,
    modelsByProvider: {},
    reasoningByProvider: {},
    fastModeByProvider: {},
  };
  const keys = new Set<string>();
  const commands: [string, unknown][] = [];
  const unexpected: string[] = [];
  const downloads: string[] = [];
  const remoteServer = {
    id: "remote-1",
    name: "Studio Mac",
    host: "10.0.0.12",
    port: 47842,
    created_at: 1,
    model: "parakeet-v3",
    status: "Online",
  };
  let activeRemote: string | null = null;
  let micSession = 0;

  mockIPC((command, payload) => {
    commands.push([command, payload]);
    const args = payload as Record<string, unknown> | undefined;
    switch (command) {
      case "get_settings":
        return { ...settings };
      case "save_settings": {
        const next = (args?.settings ?? {}) as Record<string, unknown>;
        if (options.failCompletionSave && next.onboarding_completed === true) {
          throw new Error("disk full");
        }
        Object.assign(settings, next);
        return null;
      }
      case "get_model_status":
        return { models: Object.values(voiceModels).map((item) => ({ ...item })) };
      case "download_model":
        downloads.push(String(args?.modelName));
        return null;
      case "cancel_download":
        return null;
      case "apply_dictation_place":
        return { failed: null, peer: activeRemote, cloud: false, model: settings.current_model, engine: settings.current_model_engine };
      case "get_microphone_permission_status":
        return options.micGranted === false ? "not_determined" : "granted";
      case "check_accessibility_permission":
        return options.accessibilityGranted !== false;
      case "open_microphone_settings":
      case "open_accessibility_settings":
        return null;
      case "start_microphone_test":
        return `mic-${++micSession}`;
      case "stop_microphone_test":
      case "set_audio_device":
        return null;
      case "get_audio_devices":
        return [];
      case "get_current_audio_device":
        return "Built-in Microphone";
      case "island_quick_options":
        return { mic: { options: [{ id: "microphone_default", label: "System default", disabled: false, checked: true }] } };
      case "get_shortcut_settings":
        return { bindings: [] };
      case "get_effective_primary_shortcut":
        return { binding: null, hotkey: settings.hotkey, mode: settings.recording_mode === "push_to_talk" ? "hold" : "toggle" };
      case "check_recording_shortcut":
        return { ok: true };
      case "set_primary_recording_shortcut": {
        const request = args?.request as { kind: string; value: string; mode: string };
        settings.hotkey = request.kind === "combo" ? request.value : "";
        settings.recording_mode = request.mode === "hold" ? "push_to_talk" : "toggle";
        return { binding: null, hotkey: settings.hotkey, mode: request.mode };
      }
      case "set_hotkey_capture":
        return null;
      case "get_onboarding_try":
        return { kind: "tries", left: 3 };
      case "start_onboarding_try":
        return { id: "try-1", left: 2 };
      case "stop_onboarding_try":
        return { heard: "", cleaned: null };
      case "cancel_onboarding_try":
      case "arm_onboarding_try":
        return null;
      case "get_telemetry_status":
        return null;
      case "set_telemetry_consent":
      case "record_onboarding_completed":
        return null;
      case "get_ai_settings":
        return { ...ai };
      case "get_ai_settings_for_provider":
        return { ...ai, provider: args?.provider, hasApiKey: keys.has(`ai_api_key_${String(args?.provider)}`) };
      case "update_ai_settings":
        Object.assign(ai, { enabled: args?.enabled, provider: args?.provider, model: args?.model, hasApiKey: true });
        return null;
      case "list_ai_providers":
        return ["claude-code", "codex", "opencode", "openai", "anthropic", "gemini", "groq", "openrouter"].map((id) => ({ id, label: id, status: "production" }));
      case "probe_agent_cli":
        return { state: "missing", reasoningLevels: [], supportsFastMode: false };
      case "list_provider_models":
        return [{ id: "fast-model", name: "Fast model", recommended: true, smallFast: true }];
      case "get_openai_config":
        return { baseUrl: "https://api.openai.com/v1" };
      case "validate_ai_api_key":
      case "cache_ai_api_key":
        return null;
      case "keyring_has":
        return keys.has(String(args?.key));
      case "keyring_get":
        return keys.has(String(args?.key)) ? "saved-key" : null;
      case "keyring_set":
        keys.add(String(args?.key));
        return null;
      case "keyring_delete":
        keys.delete(String(args?.key));
        return null;
      case "validate_stt_key":
        voiceModels.soniox.downloaded = true;
        voiceModels.soniox.requires_setup = false;
        return null;
      case "get_enhancement_options":
        return { preset: ai.enabled ? "CleanDictation" : "PersonalDictation" };
      case "update_enhancement_options":
        return null;
      case "get_local_light_status":
        return { supported: false, platform: null, enabled: false, published: false, state: { state: "unsupported" }, download_size: 0, model_size: 0, installed_size: 0 };
      case "list_remote_servers":
        return options.remote ? [{ ...remoteServer }] : [];
      case "discover_remote_servers":
        return [];
      case "check_remote_server_status":
        return { ...remoteServer };
      case "get_active_remote_server":
        return activeRemote;
      case "set_active_remote_server":
        activeRemote = (args?.serverId as string | null) ?? null;
        return true;
      case "probe_remote_identity":
        return "a".repeat(64);
      case "get_local_machine_id":
        return "this-mac";
      case "record_observability_event":
        return null;
      default:
        unexpected.push(command);
        throw new Error(`Unexpected command: ${command}`);
    }
  });

  const complete = vi.fn();
  const openAnyway = vi.fn();
  render(
    <SettingsProvider>
      <Setup
        complete={complete}
        onOpenAnyway={openAnyway}
        licenseStatus={options.licenseStatus}
        licenseCheckFailed={options.licenseCheckFailed}
        onStartTrial={options.onStartTrial}
        onActivateLicense={options.onActivateLicense}
        onRecheckLicense={options.onRecheckLicense}
      />
    </SettingsProvider>,
  );
  return { settings, voiceModels, ai, keys, commands, unexpected, downloads, complete, openAnyway, remoteServer };
}

const click = async (user: User, name: string | RegExp) =>
  user.click(await screen.findByRole("button", { name }));
const progress = () => screen.getByRole("progressbar", { name: "Setup progress" });
const continueOn = async (user: User, heading: string | RegExp, value: string) => {
  await click(user, /^continue/i);
  await screen.findByRole("heading", { name: heading });
  expect(progress()).toHaveAttribute("aria-valuenow", value);
};

async function toShortcut(user: User) {
  await click(user, "Get started");
  await screen.findByRole("heading", { name: "Say something" });
  expect(progress()).toHaveAttribute("aria-valuenow", "2");
  await continueOn(user, "Choose your voice engine", "3");
  await continueOn(user, "Set up your voice", "4");
  await continueOn(user, "Your shortcut", "5");
}

async function toTry(user: User) {
  await toShortcut(user);
  await continueOn(user, "Say your first words", "6");
}

async function toPolish(user: User) {
  await toTry(user);
  await click(user, "Skip for now");
  await screen.findByRole("heading", { name: "Clean up as you talk" });
  expect(progress()).toHaveAttribute("aria-valuenow", "7");
}

async function toFinal(user: User) {
  await toPolish(user);
  await click(user, "Skip for now");
  expect(progress()).toHaveAttribute("aria-valuenow", "8");
}

beforeEach(() => {
  localStorage.clear();
  shellOpen.mockReset();
});

it("opens on the promise and counts the real eight steps", async () => {
  launch();
  expect(await screen.findByRole("heading", { name: /say it messy/i })).toBeInTheDocument();
  expect(screen.getByText(/press a key, talk, and the words appear/i)).toBeInTheDocument();
  expect(screen.getByText("You say")).toBeInTheDocument();
  expect(screen.getByText("Let’s move the sync to Friday at 3.")).toBeInTheDocument();
  expect(screen.getByText(/takes about three minutes, plus the download/i)).toBeInTheDocument();
  expect(screen.getByText("Free for 7 days, no card. We ask for your name and email at the end.")).toBeInTheDocument();
  expect(progress()).toHaveAttribute("aria-valuemax", "8");
  expect(progress()).toHaveAttribute("aria-valuenow", "1");
});

it("walks the licensed local path from promise to ready and finishes once", async () => {
  const user = userEvent.setup();
  const harness = launch({ licenseStatus: { status: "licensed", license_type: "pro" } });
  await toFinal(user);
  expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
  expect(screen.getByText("System default")).toBeInTheDocument();
  expect(screen.getByText(/Parakeet V3 · English/)).toBeInTheDocument();
  expect(screen.getByText("License active")).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Start using Voicetypr" }));
  await waitFor(() => expect(harness.complete).toHaveBeenCalledWith(undefined));
  expect(harness.settings.onboarding_completed).toBe(true);
  expect(harness.commands.map(([command]) => command)).toContain("record_onboarding_completed");
  expect(harness.unexpected).toEqual([]);
});

it("combines language and model download in one voice-setup step and reaches Almost ready", async () => {
  const user = userEvent.setup();
  const harness = launch({ localReady: false });
  await click(user, "Get started");
  await click(user, /^continue/i);
  await click(user, /^continue/i);
  await screen.findByRole("heading", { name: "Set up your voice" });
  expect(screen.getByText("You speak")).toBeInTheDocument();
  expect(screen.getByRole("textbox", { name: "Search language" })).toBeInTheDocument();
  expect(screen.getByRole("listbox", { name: "Language" })).toBeInTheDocument();
  // Arriving, picking a model and looking around download nothing.
  await user.click(screen.getByRole("button", { name: "Choose another model" }));
  await user.click(screen.getByRole("radio", { name: "Large v3" }));
  expect(screen.getByRole("radio", { name: "Large v3" })).toBeChecked();
  await user.click(screen.getByRole("radio", { name: "Parakeet V3" }));
  expect(screen.getByRole("button", { name: "Download and continue" })).toBeEnabled();
  expect(harness.downloads).toEqual([]);
  await click(user, "Download Parakeet V3");
  expect(harness.downloads).toEqual(["parakeet-v3"]);
  await act(async () => emit("download-progress", { model: "parakeet-v3", progress: 42 }));
  expect(screen.getByRole("progressbar", { name: /Downloading Parakeet V3/ })).toHaveAttribute("aria-valuenow", "42");
  await click(user, "Continue while it downloads");
  await screen.findByRole("heading", { name: "Your shortcut" });
  await click(user, /^continue/i);
  expect(await screen.findByRole("heading", { name: "Almost ready" })).toBeInTheDocument();
  expect(screen.getByText(/this screen moves on by itself/i)).toBeInTheDocument();
  expect(harness.unexpected).toEqual([]);
});

it("connects Soniox in the cloud voice-setup step with its key and language picker", async () => {
  const user = userEvent.setup();
  const harness = launch();
  await click(user, "Get started");
  await click(user, /^continue/i);
  await screen.findByRole("heading", { name: "Choose your voice engine" });
  await user.click(screen.getByRole("radio", { name: /^cloud/i }));
  await click(user, /^continue$/i);
  await screen.findByRole("heading", { name: "Connect your cloud provider" });
  for (const provider of ["Soniox", "Deepgram", "Meta Muse", "AssemblyAI", "OpenAI", "Groq", "Cohere", "Gemini"]) {
    expect(screen.getByText(provider)).toBeInTheDocument();
  }
  expect(screen.getAllByText("Live words").length).toBeGreaterThan(0);
  expect(screen.getAllByText("After you stop").length).toBeGreaterThan(0);
  expect(screen.getByText("You speak")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /^continue/i })).toBeDisabled();
  await user.click(screen.getByRole("button", { name: "Add API key for Soniox" }));
  await user.type(screen.getByLabelText("API Key"), "soniox-test-key");
  await user.click(screen.getByRole("button", { name: "Save and continue" }));
  expect(await screen.findByText("In use")).toBeInTheDocument();
  expect(harness.settings.current_model).toBe("soniox");
  expect(harness.keys.has("stt_api_key_soniox")).toBe(true);
  const cta = await screen.findByRole("button", { name: "Continue with Soniox" });
  expect(cta).toBeEnabled();
  await user.click(cta);
  await screen.findByRole("heading", { name: "Your shortcut" });
  expect(harness.unexpected).toEqual([]);
});

it("selects an online computer on the network in voice setup", async () => {
  const user = userEvent.setup();
  const harness = launch({ remote: true });
  await click(user, "Get started");
  await click(user, /^continue/i);
  await screen.findByRole("heading", { name: "Choose your voice engine" });
  await user.click(screen.getByRole("radio", { name: /^another computer/i }));
  await click(user, /^continue$/i);
  await screen.findByRole("heading", { name: "Use your other computer" });
  await user.click(await screen.findByRole("button", { name: /^use$/i }));
  await screen.findByText("In use");
  const cta = screen.getByRole("button", { name: /^continue$/i });
  await waitFor(() => expect(cta).toBeEnabled());
  await user.click(cta);
  await screen.findByRole("heading", { name: "Your shortcut" });
  expect(harness.commands).toContainEqual(["set_active_remote_server", { serverId: "remote-1" }]);
  expect(harness.unexpected).toEqual([]);
});

it("connects an AI account in place on Polish", async () => {
  const user = userEvent.setup();
  const harness = launch();
  await toPolish(user);
  expect(screen.getByText("With Polish")).toBeInTheDocument();
  await user.click(screen.getByRole("tab", { name: "An AI account" }));
  const input = await screen.findByLabelText("OpenAI API key");
  await user.type(input, "openai-test-key");
  await user.click(within(input.closest("form")!).getByRole("button", { name: "Connect" }));
  const use = await screen.findByRole("button", { name: "Use OpenAI" });
  await waitFor(() => expect(use).toBeEnabled());
  expect(harness.ai).toMatchObject({ enabled: true, provider: "openai", model: "fast-model" });
  expect(harness.keys.has("ai_api_key_openai")).toBe(true);
  await user.click(use);
  await waitFor(() => expect(progress()).toHaveAttribute("aria-valuenow", "8"));
  expect(harness.unexpected).toEqual([]);
});

it("starts a trial on the final step and shows the ready summary", async () => {
  const user = userEvent.setup();
  const startTrial = vi.fn(async () => null as TrialStartError | null);
  const harness = launch({ licenseStatus: null, onStartTrial: startTrial });
  await toFinal(user);
  expect(await screen.findByRole("heading", { name: "Start Your Trial" })).toBeInTheDocument();
  await user.type(screen.getByLabelText("Name"), "Ada");
  await user.type(screen.getByLabelText("Email"), "ada@example.com");
  await user.click(screen.getByRole("button", { name: "Start 7-day trial" }));
  expect(await screen.findByRole("heading", { name: "You’re Ready" })).toBeInTheDocument();
  expect(screen.getByText("7-day trial started")).toBeInTheDocument();
  expect(startTrial).toHaveBeenCalledWith("Ada", "ada@example.com");
  expect(harness.unexpected).toEqual([]);
});

it("activates a license key in place on the final step", async () => {
  const user = userEvent.setup();
  const activate = vi.fn(async () => null as string | null);
  const harness = launch({ licenseStatus: null, onActivateLicense: activate });
  await toFinal(user);
  await user.click(await screen.findByRole("button", { name: "I have a license key" }));
  expect(await screen.findByRole("heading", { name: "Enter Your License" })).toBeInTheDocument();
  await user.type(screen.getByLabelText("Licence key"), "VT-TEST-KEY");
  await user.click(screen.getByRole("button", { name: "Activate Voicetypr" }));
  expect(await screen.findByRole("heading", { name: "You’re Ready" })).toBeInTheDocument();
  expect(screen.getByText("License active")).toBeInTheDocument();
  expect(activate).toHaveBeenCalledWith("VT-TEST-KEY");
  expect(harness.unexpected).toEqual([]);
});

it("resumes on a saved new-format step and Finish later leaves through Home", async () => {
  rememberResumeStep("shortcut");
  const user = userEvent.setup();
  const harness = launch({ licenseStatus: { status: "licensed", license_type: "pro" } });
  expect(await screen.findByRole("heading", { name: "Your shortcut" })).toBeInTheDocument();
  expect(progress()).toHaveAttribute("aria-valuenow", "5");
  await user.click(screen.getByRole("button", { name: "Finish later" }));
  await waitFor(() => expect(harness.complete).toHaveBeenCalledWith("history"));
  expect(setupLeftForLater()).toBe("shortcut");
  expect(harness.unexpected).toEqual([]);
});

it("lets expired-trial users open the license key form, go back, and activate a key", async () => {
  rememberResumeStep("buy");
  const user = userEvent.setup();
  const activate = vi.fn(async () => null as string | null);
  const harness = launch({ licenseStatus: { status: "expired" }, onActivateLicense: activate });
  expect(await screen.findByRole("heading", { name: "Your free week is over" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "I have a license key" }));
  expect(await screen.findByRole("heading", { name: "Enter Your License" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Buy a license instead" }));
  expect(await screen.findByRole("heading", { name: "Your free week is over" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "I have a license key" }));
  await user.type(await screen.findByLabelText("Licence key"), "VT-EXPIRED-KEY");
  await user.click(screen.getByRole("button", { name: "Activate Voicetypr" }));
  expect(await screen.findByRole("heading", { name: "You’re Ready" })).toBeInTheDocument();
  expect(activate).toHaveBeenCalledWith("VT-EXPIRED-KEY");
  expect(harness.unexpected).toEqual([]);
});

it("shows Recheck when license check fails and lets offline trial users return to edit details", async () => {
  rememberResumeStep("buy");
  const user = userEvent.setup();
  const recheck = vi.fn(async () => undefined);
  launch({ licenseStatus: null, licenseCheckFailed: true, onRecheckLicense: recheck });
  expect(await screen.findByRole("heading", { name: "Couldn’t check your licence" })).toBeInTheDocument();
  expect(screen.queryByRole("heading", { name: "Your free week is over" })).not.toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Recheck" }));
  expect(recheck).toHaveBeenCalledTimes(1);

  const startTrial = vi.fn(async () => "trial_unreachable" as TrialStartError);
  launch({ licenseStatus: null, onStartTrial: startTrial });
  const nameInputs = await screen.findAllByLabelText("Name");
  const emailInputs = screen.getAllByLabelText("Email");
  await user.type(nameInputs[nameInputs.length - 1]!, "Ada");
  await user.type(emailInputs[emailInputs.length - 1]!, "ada@example.com");
  const startButtons = screen.getAllByRole("button", { name: "Start 7-day trial" });
  await user.click(startButtons[startButtons.length - 1]!);
  expect(await screen.findByRole("heading", { name: "Can’t Reach Voicetypr" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Edit details" }));
  expect(await screen.findByRole("heading", { name: "Start Your Trial" })).toBeInTheDocument();
});

it("keeps Skip Accessibility disabled until macOS microphone permission is granted", async () => {
  const user = userEvent.setup();
  launch({ micGranted: false, accessibilityGranted: false });
  await click(user, "Get started");
  await screen.findByRole("heading", { name: /let voicetypr hear you/i });
  // Enable Accessibility is the main action, so there is one skip link and no Continue.
  expect(screen.queryByRole("button", { name: /^continue$/i })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /skip accessibility/i })).toBeDisabled();
});

it("shows the remote server name in the Step 8 summary instead of a stale local model", async () => {
  const user = userEvent.setup();
  const harness = launch({ remote: true, licenseStatus: { status: "licensed", license_type: "pro" } });
  await click(user, "Get started");
  await click(user, /^continue/i);
  await screen.findByRole("heading", { name: "Choose your voice engine" });
  await user.click(screen.getByRole("radio", { name: /^another computer/i }));
  await click(user, /^continue$/i);
  await user.click(await screen.findByRole("button", { name: /^use$/i }));
  await screen.findByText("In use");
  await click(user, /^continue$/i);
  await click(user, /^continue$/i);
  await click(user, "Skip for now");
  await click(user, "Skip for now");
  expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
  expect(screen.getByText(/Studio Mac · English/)).toBeInTheDocument();
  expect(screen.queryByText(/Parakeet V3 · English/)).not.toBeInTheDocument();
  expect(harness.unexpected).toEqual([]);
});

it("persists telemetry consent and offers Open Voicetypr anyway when completion save fails", async () => {
  rememberResumeStep("buy");
  const user = userEvent.setup();
  const harness = launch({ licenseStatus: { status: "licensed", license_type: "pro" }, failCompletionSave: true });
  expect(await screen.findByRole("heading", { name: "Welcome back" })).toBeInTheDocument();
  await user.click(screen.getByRole("button", { name: "Start using Voicetypr" }));
  const openAnyway = await screen.findByRole("button", { name: "Open Voicetypr anyway" });
  await user.click(openAnyway);
  await waitFor(() => expect(harness.openAnyway).toHaveBeenCalledTimes(1));
  expect(harness.commands.some(([command]) => command === "set_telemetry_consent")).toBe(true);
});

it("stops a running download on Cancel and starts it again only when asked", async () => {
  rememberResumeStep("engine");
  const user = userEvent.setup();
  const harness = launch({ localReady: false });
  await click(user, "Download Parakeet V3");
  await user.click(await screen.findByRole("button", { name: "Cancel downloading Parakeet V3" }));
  expect(harness.commands).toContainEqual(["cancel_download", { modelName: "parakeet-v3" }]);
  expect(harness.downloads).toEqual(["parakeet-v3"]);
});

it("replaces a running download when the new language needs another model", async () => {
  rememberResumeStep("engine");
  const user = userEvent.setup();
  const harness = launch({ localReady: false });
  harness.voiceModels["large-v3"].supported_languages = ["en", "hi"];
  await act(async () => emit("model-downloaded", { model: "none" }));
  await click(user, "Download Parakeet V3");
  await user.type(screen.getByRole("textbox", { name: "Search language" }), "हिन्दी");
  await user.click(screen.getByRole("option", { name: /Hindi/ }));
  await waitFor(() => expect(harness.downloads).toEqual(["parakeet-v3", "large-v3"]));
  const order = harness.commands.map(([command]) => command).filter((command) => command.endsWith("_download") || command === "download_model");
  expect(order).toEqual(["download_model", "cancel_download", "download_model"]);
  expect(harness.settings).toMatchObject({ speech_language: "hi", current_model: "large-v3" });
  expect(await screen.findByRole("radio", { name: "Large v3" })).toBeChecked();
});

it("goes back from the last step and puts focus on the heading of the step it opens", async () => {
  rememberResumeStep("buy");
  const user = userEvent.setup();
  launch({ licenseStatus: null });
  await screen.findByRole("heading", { name: "Start Your Trial" });
  await user.click(screen.getByRole("button", { name: "Back" }));
  expect(await screen.findByRole("heading", { name: "Clean up as you talk" })).toHaveFocus();
  // The tabs answer to arrow keys and are one tab stop.
  const app = screen.getByRole("tab", { name: /an app on this/i });
  app.focus();
  await user.keyboard("{ArrowRight}");
  const account = screen.getByRole("tab", { name: "An AI account" });
  expect(account).toHaveFocus();
  expect(account).toHaveAttribute("aria-selected", "true");
  expect(app).toHaveAttribute("tabindex", "-1");
  expect(screen.getByRole("tabpanel", { name: "An AI account" })).toBeInTheDocument();
});

it("moves between voice engines with the arrow keys", async () => {
  rememberResumeStep("source");
  const user = userEvent.setup();
  launch();
  const local = await screen.findByRole("radio", { name: /on this mac/i });
  expect(local).not.toHaveTextContent(/parakeet/i);
  local.focus();
  await user.keyboard("{ArrowRight}");
  expect(screen.getByRole("radio", { name: /^cloud/i })).toBeChecked();
  expect(screen.getByRole("radio", { name: /^cloud/i })).toHaveFocus();
  await user.keyboard("{Home}");
  expect(local).toBeChecked();
});

it("shows Tap or hold as the current mode to a user who has it, and to nobody else", async () => {
  rememberResumeStep("shortcut");
  const user = userEvent.setup();
  const harness = launch({ recordingMode: "hybrid" });
  expect(await screen.findByRole("radio", { name: /^tap or hold/i })).toBeChecked();
  expect(screen.getAllByRole("radio", { checked: true })).toHaveLength(1);
  await click(user, "Continue");
  await screen.findByRole("heading", { name: "Say your first words" });
  expect(harness.settings.recording_mode).toBe("hybrid");
});

it("offers the two plain modes when Tap or hold is not in use", async () => {
  rememberResumeStep("shortcut");
  launch();
  expect(await screen.findByRole("radio", { name: /^press to start/i })).toBeChecked();
  expect(screen.queryByRole("radio", { name: /^tap or hold/i })).toBeNull();
});

it("opens the report about a failed download from Get help, and an empty one from Report a problem", async () => {
  rememberResumeStep("engine");
  const user = userEvent.setup();
  launch({ localReady: false });
  await click(user, "Download Parakeet V3");
  expect(screen.queryByRole("button", { name: "Get help" })).toBeNull();
  await act(async () => emit("download-error", { model: "parakeet-v3", engine: "parakeet", error: "failed writing /Users/ada/models" }));
  await click(user, "Get help");
  const report = within(await screen.findByRole("dialog", { name: "Report a problem" }));
  expect(report.getByLabelText("Report message")).toHaveValue(
    "Setup step 4 of 8 (setting up your voice): the voice model download stopped.\n\n",
  );
  await user.click(report.getByRole("button", { name: "Close" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await click(user, "Report a problem");
  expect(await screen.findByLabelText("Report message")).toHaveValue("");
});

it("names no one on the trial screen, and offers Get help when Voicetypr can’t be reached", async () => {
  rememberResumeStep("buy");
  const user = userEvent.setup();
  launch({ licenseStatus: null, onStartTrial: async () => "trial_unreachable" });
  await screen.findByRole("heading", { name: "Start Your Trial" });
  expect(screen.getByText(/We ask so we can reach you\./)).toBeInTheDocument();
  expect(document.body).not.toHaveTextContent(/moinul/i);
  await user.type(screen.getByLabelText("Name"), "Ada");
  await user.type(screen.getByLabelText("Email"), "ada@example.com");
  await click(user, "Start 7-day trial");
  await screen.findByRole("heading", { name: "Can’t Reach Voicetypr" });
  await click(user, "Get help");
  expect(await screen.findByLabelText("Report message")).toHaveValue(
    "Setup step 8 of 8 (your trial or license): Voicetypr couldn’t be reached.\n\n",
  );
});
