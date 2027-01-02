import { languages } from "@/components/languages";
import { useSettings } from "@/contexts/SettingsContext";
import { machineName, reasonSentence } from "@/lib/engine-switch";
import { createLogger } from "@/lib/logger";
import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

const log = createLogger("language-status");

/** What the selected source does with the spoken language (`get_language_status`). */
export type LanguageResolution =
  | { status: "honoured"; language: string }
  | { status: "unsupported"; requested: string; used: string }
  | { status: "auto_detects"; requested: string };

export interface LanguageAlternative {
  engine: SpeechModelEngine;
  model: string;
  label: string;
  /** TinyASR packs needed for the spoken languages; absent for other engines. */
  packs?: string[];
}

export interface LanguageStatus {
  resolution: LanguageResolution;
  alternative: LanguageAlternative | null;
  /** Languages the selected source can be asked for; null for a remote Voicetypr. */
  supported: string[] | null;
  /** The selected source's name, as the Transcription page lists it. */
  source_label: string;
  /** On this device with nothing ready for the language: the router's pick to download. */
  download: LanguageAlternative | null;
  /** On this device, nothing ready and no model the router would pick for the language. */
  no_local_model: boolean;
  /** Downloaded on-device models that can transcribe the language, best first. */
  local_compatible?: string[];
}

export interface LanguageNotice {
  title: string;
  description: string;
  /** The one action, when a ready source honours the language. */
  action: { label: string; alternative: LanguageAlternative } | null;
  /** Otherwise, on this device: download the router's pick for the language. */
  download?: { label: string; alternative: LanguageAlternative } | null;
}

const nameOf = (code: string) => languages.find((entry) => entry.value === code)?.label ?? code;

/** The reason in the user's words and the one action; null when the choice is honoured. */
export function languageNotice(status: LanguageStatus | null): LanguageNotice | null {
  if (!status || status.resolution.status === "honoured") return null;
  const requested = nameOf(status.resolution.requested);
  const action = status.alternative
    ? { label: `Use ${status.alternative.label} for ${requested}`, alternative: status.alternative }
    : null;
  const download =
    !action && status.download
      ? { label: `Download ${status.download.label}`, alternative: status.download }
      : null;
  const next = action
    ? ""
    : download
      ? ` ${reasonSentence(download.alternative.label, "alternative", { language: requested, languages: [requested], machine: machineName() })}`
      : status.no_local_model
        ? ` Voicetypr has no recommended model for ${requested} on this ${machineName()}.`
        : ` Download a model that supports ${requested}.`;
  const sourceName = status.source_label;
  if (status.resolution.status === "unsupported") {
    return {
      title: `${sourceName} can't transcribe ${requested}`,
      description: `It writes ${nameOf(status.resolution.used)} instead.${next}`,
      action,
      download,
    };
  }
  return {
    title: `${sourceName} picks the language itself`,
    description: `On Windows it doesn't take your choice of ${requested} and may write another language.${next}`,
    action,
    download,
  };
}

const supportedLanguageCodes = new Set(languages.map((language) => language.value));

function canonicalSpokenLanguages(spoken: readonly string[] | undefined): string {
  return [...new Set((spoken ?? []).filter((code) => supportedLanguageCodes.has(code)))].sort().join(",");
}

/** Events after which the selected source, its readiness or its alternatives may differ. */
const SOURCE_EVENTS = [
  "model-changed",
  "sharing-status-changed",
  "model-downloaded",
  "model-deleted",
  "stt-key-saved",
  "stt-key-removed",
  "settings-changed",
];

/**
 * Re-read whenever the language or the source changes. A changed setting hides
 * the old answer at once; an event-only re-read keeps it up until the new one lands.
 */
export function useLanguageStatus(): LanguageStatus | null {
  const { settings } = useSettings();
  const [status, setStatus] = useState<{ key: string; value: LanguageStatus | null } | null>(null);
  const [revision, setRevision] = useState(0);
  const settingsKey = settings
    ? [
        settings.speech_language,
        settings.current_model_engine,
        settings.current_model,
        settings.transcription_acceleration ?? "auto",
        canonicalSpokenLanguages(settings.spoken_languages),
      ].join("\0")
    : null;
  useEffect(() => {
    const unlisteners = SOURCE_EVENTS.map((event) => listen(event, () => setRevision((value) => value + 1)));
    return () => unlisteners.forEach((unlisten) => void unlisten.then((stop) => stop()).catch(() => {}));
  }, []);
  useEffect(() => {
    if (settingsKey === null) return;
    let active = true;
    invoke<LanguageStatus>("get_language_status")
      .then((value) => {
        if (active) setStatus({ key: settingsKey, value: value?.resolution ? value : null });
      })
      .catch((error) => {
        log.error("Failed to read language status:", error);
        if (active) setStatus({ key: settingsKey, value: null });
      });
    return () => {
      active = false;
    };
  }, [settingsKey, revision]);
  return status && status.key === settingsKey ? status.value : null;
}
