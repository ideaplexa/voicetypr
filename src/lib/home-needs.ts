import type { ScreenId, SettingsPane } from "@/components/navigation";
import type { SourceFilter } from "@/components/sections/models/types";
import type { HomeStatus, LicenseProblem } from "@/lib/home-readiness";
import { deliveryFeedback } from "@/lib/kept-delivery";
import type { DeliveryIssue, DictationRecovery, RecoveryKind } from "@/types/island-events";
import type { LanguageNotice } from "@/lib/language-status";
import type { ShortcutNotice } from "@/lib/shortcut-status";
import type { SpeechModelEngine } from "@/types";

/** A failed dictation whose audio is still kept, as reported by `list_kept_dictations`. */
export interface KeptRecording {
  id: string;
  engine_short: string;
  alt_engine_short: string | null;
  alt_engine_id: string | null;
  remaining_ms: number;
  busy: boolean;
  retry_ready?: boolean;
  retry_failed?: boolean;
  source_changed?: boolean;
  partial?: DictationRecovery["partial"];
  unsaved?: boolean;
  delivery_issue?: DeliveryIssue | null;
  kind?: RecoveryKind;
}

export type NeedAction =
  | { kind: "retry"; id: string; engine: string | null; anyway?: boolean }
  | { kind: "discard"; id: string }
  | { kind: "install" }
  | { kind: "restart" }
  | { kind: "screen"; screen: ScreenId; source?: SourceFilter }
  | { kind: "pane"; pane: SettingsPane }
  | { kind: "setup" }
  | { kind: "use_source"; engine: SpeechModelEngine; model: string };

export interface NeedRow {
  id: string;
  icon: "retry" | "update" | "license" | "microphone" | "accessibility" | "source" | "setup" | "language" | "shortcut";
  title: string;
  description: string;
  button: string;
  disabled?: boolean;
  action: NeedAction;
  discard?: { kind: "discard"; id: string };
  discardLabel?: "Delete audio";
  alternative?: { kind: "retry"; id: string; engine: string };
}

const licenseHelp: Record<LicenseProblem, { description: string; button: string }> = {
  trial_not_started: { description: "7 days free, no card needed.", button: "Start trial" },
  trial_ended: { description: "Buy a license or enter your key to keep dictating.", button: "Open license" },
  // Opening the license page rechecks it.
  check_failed: { description: "Connect to the internet, then recheck. This doesn't mean your trial ended.", button: "Recheck" },
};

function minutesLeft(ms: number): string {
  if (ms > 24 * 60 * 60 * 1000) {
    const days = Math.ceil(ms / (24 * 60 * 60 * 1000));
    return `${days} more days`;
  }
  const minutes = Math.max(1, Math.ceil(ms / 60_000));
  return `${minutes} more ${minutes === 1 ? "minute" : "minutes"}`;
}

/** Why a kept recording is on Home, decided by its kind alone; how long it stays is a separate clause. */
function keptReason(clip: KeptRecording): string {
  if (clip.kind === "incomplete" && clip.partial) {
    const ms = clip.partial.captured_ms;
    const duration = ms === null ? "" : ms < 1000 ? " Less than a second survived." : ` ${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")} of audio survived.`;
    return `${clip.partial.disk_full ? "Disk full. " : ""}Recording incomplete.${duration}`;
  }
  if (clip.retry_failed && clip.kind !== "incomplete" && clip.kind !== "unknown") return "Recording kept.";
  const reasons: Record<RecoveryKind, string> = {
    no_speech: "No speech heard.",
    unknown: "Recovered after an interrupted save. Audio may be incomplete.",
    engine_timed_out: `${clip.engine_short} ran out of time.`,
    engine_failed: `${clip.engine_short} couldn't finish it.`,
    key_rejected: `${clip.engine_short} rejected the key. Update it in Transcription, then retry.`,
    incomplete: "Recording cut short. Only the audio before that was kept.",
    cloud_failed: `${clip.engine_short} couldn't finish it.`,
    network_offline: `${clip.engine_short} couldn't finish it.`,
    model_missing: `${clip.engine_short} couldn't finish it.`,
    remote_offline: `${clip.engine_short} couldn't finish it.`,
    integrity: `${clip.engine_short} couldn't finish it.`,
    mic_dropped_empty: `${clip.engine_short} couldn't finish it.`,
    no_audio: "No audio detected.",
  };
  return reasons[clip.kind ?? "engine_failed"];
}

function keptFor(clip: KeptRecording): string {
  if (clip.unsaved) return "Only part may be available. It may not survive quitting.";
  return clip.kind === "no_speech" && clip.remaining_ms <= 30_000 ? "Audio kept temporarily for 30 seconds." : `Audio kept for ${minutesLeft(clip.remaining_ms)}.`;
}

/** A stored shortcut that can't record: its reason and the one way to fix it. */
export function shortcutNeed({ reason }: ShortcutNotice): NeedRow {
  return { id: "shortcut", icon: "shortcut", title: "Your shortcut needs changing", description: reason, button: "Choose a shortcut", action: { kind: "screen", screen: "recording" } };
}

export function homeNeeds({
  kept,
  updateVersion,
  updateInstall = "idle",
  status,
  accessibilityMissing,
  setupLeftAt = null,
  language = null,
  shortcut = null,
}: {
  /** A stored shortcut that can't record (shortcut-status.ts). */
  shortcut?: ShortcutNotice | null;
  /** The selected source can't honour the spoken language (language-status.ts). */
  language?: LanguageNotice | null;
  kept: KeptRecording[];
  updateVersion: string | null;
  /** Shared install state: the row never offers a second install while one runs. */
  updateInstall?: "idle" | "prompting" | "installing" | "restart_pending";
  status: HomeStatus;
  accessibilityMissing: boolean;
  /** What setup still has to do when the user left it with Finish later. */
  setupLeftAt?: string | null;
}): NeedRow[] {
  const rows: NeedRow[] = kept.map((clip) => {
    // A timed-out or failed engine retries on the same model first; another model is the alternative.
    if (clip.source_changed) {
      const capture = clip.kind === "incomplete" || clip.kind === "unknown" ? keptReason(clip) + " " : "";
      const history = clip.delivery_issue === "transcribe_for_history";
      return {
        id: `kept:${clip.id}`, icon: "retry", title: "Original source unavailable",
        description: `Reconnect it or choose an on-device model. ${history ? "Transcribe again for History only. " : ""}${capture}${keptFor(clip)}`,
        button: clip.busy ? "Retrying…" : history ? "Transcribe again" : "Retry",
        disabled: clip.busy || clip.retry_ready === false,
        action: { kind: "retry", id: clip.id, engine: null },
        discard: { kind: "discard", id: clip.id }, discardLabel: "Delete audio",
        ...(clip.alt_engine_short && clip.alt_engine_id ? { alternative: { kind: "retry" as const, id: clip.id, engine: clip.alt_engine_id } } : {}),
      };
    }
    if (clip.delivery_issue) {
      const [title, description, label] = deliveryFeedback[clip.delivery_issue];
      return {
        id: `kept:${clip.id}`, icon: "retry", title,
        description: `${description}. ${clip.kind === "incomplete" || clip.kind === "unknown" ? keptReason(clip) + " " : ""}${keptFor(clip)}`,
        button: clip.busy ? "Retrying…" : label,
        disabled: clip.busy || clip.retry_ready === false,
        action: clip.delivery_issue === "check" ? { kind: "screen", screen: "history" } : { kind: "retry", id: clip.id, engine: null },
        discard: { kind: "discard", id: clip.id }, discardLabel: "Delete audio",
      };
    }
    const sameModelFirst = clip.retry_failed || clip.kind === "engine_timed_out" || clip.kind === "engine_failed";
    return {
    id: `kept:${clip.id}`,
    icon: "retry",
    title: clip.retry_failed ? `${clip.engine_short} couldn't transcribe this` : "A recording was kept",
    description: `${keptReason(clip)} ${keptFor(clip)}`,
    button: clip.busy ? "Retrying…" : clip.retry_ready === false ? "Finishing…" : clip.retry_failed ? "Retry again" : clip.kind === "no_speech" ? "Transcribe anyway" : "Retry",
    disabled: clip.busy || clip.retry_ready === false,
    // Null reuses the failed selection, or the current source if nothing was attempted.
    action: { kind: "retry", id: clip.id, engine: sameModelFirst || clip.kind === "unknown" || clip.kind === "incomplete" ? null : clip.alt_engine_id, ...(clip.kind === "no_speech" ? { anyway: true } : {}) },
    discard: { kind: "discard", id: clip.id },
    ...(clip.retry_failed ? { discardLabel: "Delete audio" as const } : {}),
    ...(sameModelFirst && clip.alt_engine_short && clip.alt_engine_id ? { alternative: { kind: "retry" as const, id: clip.id, engine: clip.alt_engine_id } } : {}),
    };
  });
  if (updateVersion) {
    const busy = updateInstall === "prompting" || updateInstall === "installing";
    rows.push(
      updateInstall === "restart_pending"
        ? {
            id: "update",
            icon: "update",
            title: `Update installed · ${updateVersion}`,
            description: "Restart Voicetypr to finish updating.",
            button: "Restart",
            action: { kind: "restart" },
          }
        : {
            id: "update",
            icon: "update",
            title: `Update ready · ${updateVersion}`,
            description: busy ? "Installing the update…" : "Installs in a few seconds and restarts Voicetypr.",
            button: busy ? "Installing…" : "Install",
            disabled: busy,
            action: { kind: "install" },
          },
    );
  }
  if (shortcut) rows.push(shortcutNeed(shortcut));
  // Setup left for later comes before what it would have set up.
  if (setupLeftAt) {
    rows.push({ id: "setup", icon: "setup", title: "Finish setting up", description: `Pick up where you left off: ${setupLeftAt}.`, button: "Continue setup", action: { kind: "setup" } });
  }
  if (!status.ready && !status.pending) {
    const action: NeedAction = status.pane
      ? { kind: "pane", pane: status.pane }
      : { kind: "screen", screen: status.screen ?? "transcription", source: status.source };
    rows.push(
      status.kind === "license"
        ? { id: "license", icon: "license", title: status.label, ...licenseHelp[status.license ?? "check_failed"], action }
        : status.kind === "microphone"
          ? { id: "microphone", icon: "microphone", title: status.label, description: "Voicetypr can't hear you until it's allowed.", button: "Fix", action }
          : { id: "source", icon: "source", title: status.label, description: "Pick a transcription source to start dictating.", button: "Set up", action },
    );
  }
  if (language)
    rows.push({
      id: "language",
      icon: "language",
      title: language.title,
      description: language.description,
      ...(language.action
        ? {
            button: language.action.label,
            action: { kind: "use_source" as const, engine: language.action.alternative.engine, model: language.action.alternative.model },
          }
        : { button: "Choose a model", action: { kind: "screen" as const, screen: "transcription" as const } }),
    });
  if (accessibilityMissing)
    rows.push({
      id: "accessibility",
      icon: "accessibility",
      title: "Accessibility access needed",
      description: "Voicetypr can't paste into other apps until it's allowed.",
      button: "Fix",
      action: { kind: "pane", pane: "advanced" },
    });
  return rows;
}

export interface TipRow {
  id: "polish" | "dictionary";
  title: string;
  description: string;
  button: string;
  screen: ScreenId;
}

export function homeTips({ polishOn, dictionaryEmpty }: { polishOn: boolean | null; dictionaryEmpty: boolean | null }): TipRow[] {
  const tips: TipRow[] = [];
  if (polishOn === false)
    tips.push({ id: "polish", title: "Turn on Polish", description: "Clean up fillers and punctuation as you paste.", button: "Set up", screen: "polish" });
  if (dictionaryEmpty === true)
    tips.push({ id: "dictionary", title: "Teach it your words", description: "Names and terms you use, spelled right every time.", button: "Add words", screen: "dictionary" });
  return tips;
}
