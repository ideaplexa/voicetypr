import { languages } from "@/components/languages";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { createLogger } from "@/lib/logger";
import { isMacOS } from "@/lib/platform";
import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

const log = createLogger("engine-switch");

/** Why the router chose a model (`recognition::router::Reason`). */
export const ROUTE_REASONS = [
  "most_accurate",
  "as_accurate_and_faster",
  "only_option",
  "todays_choice",
  "keeps_long_dictations",
  "covers_all_your_languages",
  "more_accurate_on_short_takes",
  "already_downloaded",
  "too_slow_here",
  "not_recommended_for_accuracy",
  "alternative",
] as const;
export type RouteReason = (typeof ROUTE_REASONS)[number];

export interface SwitchSource {
  engine: SpeechModelEngine;
  model: string;
  label: string;
  /** TinyASR packs needed for the spoken languages; absent for other engines. */
  packs?: string[];
}

/** A model switch the user has not dismissed yet (`commands::engine_switch`). */
export interface EngineSwitch {
  language: string;
  /** The language before the user picked `language`; Undo puts it back too. */
  from_language: string;
  from: SwitchSource;
  to: SwitchSource;
  reason: RouteReason;
  after_download?: boolean;
}

export interface PendingLanguage {
  id: number;
  language: string;
  from_language: string;
  from: SwitchSource;
  download: SwitchSource | null;
  guidance?: "slow" | "cloud";
  downloading: boolean;
  progress?: number;
}

export type LanguageChoice =
  | { status: "saved"; language: string; change: EngineSwitch | null }
  | { status: "held"; pending: PendingLanguage }
  | { status: "superseded" };

export type UndoOutcome =
  | { status: "restored"; change: EngineSwitch }
  | { status: "removed" | "changed" };

export interface ReasonContext {
  /** The dictation language, by name. */
  language: string;
  /** Every language the user speaks, by name, the dictation language first. */
  languages: readonly string[];
  machine: "Mac" | "PC";
}

const listed = (names: readonly string[]) =>
  names.length < 2 ? (names[0] ?? "") : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;

/** What each Reason says of a model, once: a notice puts the model's name before
 * it, and setup's row line is it on its own (the VOIC-4 router-setup frames). */
const PREDICATES: Record<RouteReason, (context: ReasonContext) => string> = {
  most_accurate: ({ language }) => `is the most accurate for ${language} on real speech`,
  as_accurate_and_faster: ({ language }) => `is as accurate as any model for ${language}, and faster`,
  only_option: ({ language }) => `is the only model here that does ${language} fast enough`,
  todays_choice: ({ language, machine }) => `is the model Voicetypr picks for ${language} on this ${machine}`,
  keeps_long_dictations: () => "keeps every word of long dictations",
  covers_all_your_languages: ({ languages }) => `covers ${listed(languages)}`,
  more_accurate_on_short_takes: () => "is more accurate on short takes, can drop parts of long ones",
  already_downloaded: ({ machine }) => `is already on this ${machine}, ready to use`,
  too_slow_here: ({ machine }) => `is too slow on this ${machine}`,
  not_recommended_for_accuracy: ({ language }) => `can transcribe ${language}`,
  alternative: ({ language }) => `can transcribe ${language}`,
};

/** "Parakeet V3 is as accurate as any model for German, and faster." */
export function reasonSentence(model: string, reason: RouteReason, context: ReasonContext): string {
  return `${model} ${PREDICATES[reason](context)}.`;
}

/** The row line under a model in setup: "As accurate as any model for English, and faster". */
export function reasonLine(reason: RouteReason, context: ReasonContext): string {
  const predicate = PREDICATES[reason](context).replace(/^is /, "");
  return predicate.charAt(0).toUpperCase() + predicate.slice(1);
}

export const languageName = (code: string) =>
  languages.find((entry) => entry.value === code)?.label ?? code;

export const machineName = (): ReasonContext["machine"] => (isMacOS ? "Mac" : "PC");

/** What changed and why, in the user's words. `spoken`: the languages the user
 * speaks, as codes. */
export function engineSwitchNotice(
  change: EngineSwitch,
  spoken: readonly string[] = [],
): { title: string; description: string } {
  const language = languageName(change.language);
  const languages = [change.language, ...spoken.filter((code) => code !== change.language)].map(languageName);
  return {
    title: `Switched to ${change.to.label} for ${language}`,
    description: `${change.from.label} can't transcribe ${language}. ${reasonSentence(change.to.label, change.reason, { language, languages, machine: machineName() })}`,
  };
}

/** The last switch until the user undoes or dismisses it. Callers show it only
 * while the switched-to model is still the selected one. */
export function useEngineSwitch() {
  const [change, setChange] = useState<EngineSwitch | null>(null);
  // A read started before a newer answer never overwrites it.
  const version = useRef(0);
  const show = useCallback((value: EngineSwitch | null) => {
    version.current += 1;
    setChange(value);
  }, []);
  const reload = useCallback(() => {
    const started = ++version.current;
    invoke<EngineSwitch | null>("get_engine_switch")
      .then((value) => {
        if (version.current === started) setChange(value ?? null);
      })
      .catch((error) => log.error("Failed to read the model switch:", error));
  }, []);
  useEffect(reload, [reload]);
  useTauriEvent<EngineSwitch>("engine-switched", (payload) => show(payload));
  useTauriEvent("model-changed", reload);
  // Every save says so; a new language voids the last switch (settings.rs), from the tray too.
  useTauriEvent("settings-changed", reload);
  const dismiss = useCallback(() => {
    show(null);
    void invoke("dismiss_engine_switch").catch((error) =>
      log.error("Failed to dismiss the model switch:", error),
    );
  }, [show]);
  return { change, show, reload, dismiss };
}
