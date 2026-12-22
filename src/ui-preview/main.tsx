import { createUsageFixture } from "@/ui-preview/usageFixture";
import { installOnboardingPreview } from "@/components/onboarding/onboardingPreview";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import { createFixtures, demoDownloadProgress, type OnboardingPreviewCase, type PreviewOptions } from "./fixtures";
import type { Step } from "@/components/onboarding/onboardingTypes";
import { STEP_ORDER } from "@/components/onboarding/setupSteps";
import { installPreviewPlatform } from "./platform";

const query = new URLSearchParams(location.search);
// The numbered phases of the previous onboarding still open its nearest step.
const LEGACY: Record<string, Step> = {
  "1": "promise",
  "2": "permissions",
  "3": "buy",
  setup: "permissions",
  language: "engine",
  result: "try",
  fork: "buy",
  use: "buy",
  tour: "buy",
  trial: "buy",
  done: "buy",
};
const onboardingParam = query.get("onboarding") ?? "";
const onboardingStep = LEGACY[onboardingParam] ?? STEP_ORDER.find((step) => step === onboardingParam);
if (onboardingStep) installOnboardingPreview(onboardingStep);
const onboardingCase = (query.get("case") || undefined) as OnboardingPreviewCase | undefined;
const options: PreviewOptions = {
  theme: query.get("theme") === "dark" ? "dark" : "light",
  platform: query.get("platform") === "windows" ? "windows" : "macos",
  empty: query.get("empty") === "1",
  sidebar: query.get("sidebar") === "rail" ? "rail" : "expanded",
  onboarding: onboardingStep,
  onboardingCase,
  trialNotStarted: query.get("license") === "none",
  polish: (query.get("polish") || undefined) as PreviewOptions["polish"],
  fresh: query.get("fresh") === "1",
  engineSwitched: query.get("switched") === "1",
  model: query.get("model") || undefined,
  day: query.has("day") ? Number(query.get("day")) : undefined,
  sharingOff: query.get("sharing") === "off",
  languagesFrame: query.has("languages-frame") ? Number(query.get("languages-frame")) : undefined,
  preparingFrame: query.has("preparing-frame") ? Number(query.get("preparing-frame")) : undefined,
};
document.cookie = `sidebar_state=${options.sidebar !== "rail"}; path=/`;
installPreviewPlatform(options.platform);
const fixtures = createFixtures(options);
const undoProblem = {
  "not-downloaded": "removed",
  changed: "changed",
}[query.get("undo") ?? ""];
const board = options.languagesFrame !== undefined || options.preparingFrame !== undefined;
const unknown = new Set<string>();
mockWindows("main");
mockIPC(
  (command, args) => {
    if (command === "get_usage_stats") {
      const since = args && typeof args === "object" && "since" in args && typeof args.since === "string" ? args.since : null;
      return createUsageFixture(since, options.empty);
    }
    if (command.startsWith("plugin:event|")) return null;
    if (command === "start_trial" && onboardingCase === "offline") throw "trial_unreachable";
    if (command === "start_trial" && onboardingCase === "email-used") throw "trial_email_used";
    if (command === "start_trial" && onboardingCase === "rate-limited") throw "trial_rate_limited";
    if (command === "activate_license" && onboardingCase === "key-error") throw "Invalid license key";
    if (command === "check_license_status" && onboardingCase === "check-failed") throw "error sending request";
    if (command === "stop_onboarding_try" && onboardingCase === "no-words") return { heard: "" };
    // Undo on the switch notice, when it can't go back (engine_switch.rs's two reasons).
    if (command === "undo_engine_switch") {
      const status = options.languagesFrame === 8 ? "removed" : options.languagesFrame === 9 ? "changed" : undoProblem;
      if (status) return { status };
    }
    if (command === "get_model_load_state")
      return query.get("loading") === "1" || options.preparingFrame === 5 ? { seq: 1, model: "parakeet-tdt-0.6b-v3", phase: "loading" } : null;
    if (Object.prototype.hasOwnProperty.call(fixtures, command)) return fixtures[command];
    if (!unknown.has(command)) {
      unknown.add(command);
      console.warn(`[ui-preview] unknown command: ${command}`);
    }
    return null;
  },
  { shouldMockEvents: true },
);

// Screenshot scripts drive the first try's shortcut through the app's own event.
(window as unknown as { __previewEmit: typeof emit }).__previewEmit = emit;

// Platform and IPC must exist before modules with module-level Tauri reads load.
await import("@/main");

// Let the app register its listeners before seeding a visible in-progress model.
// The Japanese notice's case shows its button before that download starts.
if (!board && onboardingCase !== "language-none" && onboardingCase !== "language-switched") {
  window.setTimeout(() => {
    void emit("download-progress", demoDownloadProgress);
  }, 1200);
}
if (options.languagesFrame === 11 || options.preparingFrame === 2 || options.preparingFrame === 3) {
  window.setTimeout(() => {
    const language = options.languagesFrame === 11;
    void emit("download-progress", {
      model: language ? "large-v3-turbo" : "nemotron-multilingual-1120ms",
      engine: language ? "whisper" : "parakeet",
      progress: language ? 64 : options.preparingFrame === 3 ? 90 : 58,
      phase: options.preparingFrame === 3 ? "compiling" : "downloading",
    });
  }, 1000);
}

// Direct modal fixtures use the same app event path as tray/deep-link navigation.
const shot = query.get("screen");
if (shot === "license" || shot?.startsWith("settings-")) {
  window.setTimeout(() => {
    void emit(
      "navigate-to-settings",
      shot === "license" ? "license" : shot.slice("settings-".length),
    );
  }, 1200);
}

// The on-device engine mid-download, or stopped by a dropped connection.
if (onboardingCase === "downloading" || onboardingCase === "download-failed") {
  let emits = 0;
  const timer = window.setInterval(() => {
    if (++emits === 6) window.clearInterval(timer);
    void (onboardingCase === "downloading"
      ? emit("download-progress", { model: "parakeet-tdt-0.6b-v3", engine: "parakeet", progress: 62, phase: "downloading" })
      : emit("download-error", { model: "parakeet-tdt-0.6b-v3", engine: "parakeet", error: "error sending request: connection reset" }));
  }, 1000);
}

// A finished first dictation, as the backend reports it after saving history.
if (onboardingCase === "heard" || onboardingCase === "polished") {
  // Repeat until the try step has subscribed; each emit shows the same result.
  let emits = 0;
  const timer = window.setInterval(() => {
    if (++emits === 6) window.clearInterval(timer);
    void emit("transcription-added", onboardingCase === "polished"
      ? {
          timestamp: "2026-11-17T09:41:00Z",
          text: "Let’s move the sync to Friday at 3, and I’ll send the notes before.",
          model: "parakeet-tdt-0.6b-v3",
          writing: { ai_applied: true, original_text: "um so let's move the sync to thursday no wait friday at three and I'll send the notes before" },
        }
      : {
          timestamp: "2026-11-17T09:41:00Z",
          text: "Um, so let’s move the sync to Thursday, no wait, Friday at three, and I’ll send the notes before.",
          model: "parakeet-tdt-0.6b-v3",
          writing: { ai_applied: false },
        });
  }, 1000);
}
