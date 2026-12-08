import { languages } from "@/components/languages";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import { createLogger } from "@/lib/logger";
import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

const log = createLogger("engine-switch");

/** Why the router chose a model (`recognition::router::Reason`). */
export type RouteReason =
  | "most_accurate"
  | "as_accurate_and_faster"
  | "only_option"
  | "todays_choice"
  | "keeps_long_dictations"
  | "covers_all_your_languages"
  | "more_accurate_on_short_takes"
  | "already_downloaded"
  | "too_slow_here"
  | "alternative";

export interface SwitchSource {
  engine: SpeechModelEngine;
  model: string;
  label: string;
}

/** A model switch the user has not dismissed yet (`commands::engine_switch`). */
export interface EngineSwitch {
  language: string;
  from: SwitchSource;
  to: SwitchSource;
  reason: RouteReason;
}

const REASONS: Record<RouteReason, (language: string) => string> = {
  most_accurate: (language) => `It is the most accurate for ${language} on real speech.`,
  as_accurate_and_faster: (language) => `It is as accurate as the others for ${language}, and faster.`,
  only_option: (language) => `It is the only model here that does ${language} fast enough.`,
  todays_choice: (language) => `It is the model Voicetypr picks for ${language} on this computer.`,
  keeps_long_dictations: () => "It keeps long dictations whole.",
  covers_all_your_languages: () => "It covers every language you speak.",
  more_accurate_on_short_takes: (language) => `It is more accurate on short ${language} dictations.`,
  already_downloaded: (language) => `It is the best downloaded model for ${language}.`,
  too_slow_here: () => "It is too slow on this computer.",
  alternative: (language) => `It does ${language}.`,
};

export const languageName = (code: string) =>
  languages.find((entry) => entry.value === code)?.label ?? code;

/** What changed and why, in the user's words. */
export function engineSwitchNotice(change: EngineSwitch): { title: string; description: string } {
  const language = languageName(change.language);
  return {
    title: `Switched to ${change.to.label} for ${language}`,
    description: `${change.from.label} can't transcribe ${language}. ${REASONS[change.reason](language)}`,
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
  const dismiss = useCallback(() => {
    show(null);
    void invoke("dismiss_engine_switch").catch((error) =>
      log.error("Failed to dismiss the model switch:", error),
    );
  }, [show]);
  return { change, show, dismiss };
}
