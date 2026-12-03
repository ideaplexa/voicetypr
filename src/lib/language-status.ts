import { languages } from "@/components/languages";
import { useSettings } from "@/contexts/SettingsContext";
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
}

export interface LanguageStatus {
  resolution: LanguageResolution;
  alternative: LanguageAlternative | null;
}

export interface LanguageNotice {
  title: string;
  description: string;
  /** The one action, when a ready source honours the language. */
  action: { label: string; alternative: LanguageAlternative } | null;
}

const nameOf = (code: string) => languages.find((entry) => entry.value === code)?.label ?? code;

/** The reason in the user's words and the one action; null when the choice is honoured. */
export function languageNotice(status: LanguageStatus | null, sourceName: string): LanguageNotice | null {
  if (!status || status.resolution.status === "honoured") return null;
  const requested = nameOf(status.resolution.requested);
  const action = status.alternative
    ? { label: `Use ${status.alternative.label} for ${requested}`, alternative: status.alternative }
    : null;
  const next = action ? "" : ` Download a model that speaks ${requested} to use it.`;
  if (status.resolution.status === "unsupported") {
    return {
      title: `${sourceName} can't transcribe ${requested}`,
      description: `It writes ${nameOf(status.resolution.used)} instead.${next}`,
      action,
    };
  }
  return {
    title: `${sourceName} picks the language itself`,
    description: `On Windows it doesn't take your choice of ${requested} and may write another language.${next}`,
    action,
  };
}

/** Re-read whenever the language or the source changes. */
export function useLanguageStatus(): LanguageStatus | null {
  const { settings } = useSettings();
  const [status, setStatus] = useState<LanguageStatus | null>(null);
  const [revision, setRevision] = useState(0);
  const key = settings ? `${settings.speech_language}\0${settings.current_model_engine}\0${settings.current_model}` : null;
  useEffect(() => {
    const unlisten = listen("model-changed", () => setRevision((value) => value + 1));
    return () => void unlisten.then((stop) => stop());
  }, []);
  useEffect(() => {
    if (key === null) return;
    let active = true;
    invoke<LanguageStatus>("get_language_status")
      .then((value) => {
        if (active && value?.resolution) setStatus(value);
      })
      .catch((error) => log.error("Failed to read language status:", error));
    return () => {
      active = false;
    };
  }, [key, revision]);
  return status;
}
