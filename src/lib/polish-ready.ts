import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { normalizeAISettings, type AISettingsResponse } from "@/components/polish/agentCli";
import { useSettings } from "@/contexts/SettingsContext";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import type { AppSettings, LocalLightDeliveryState, LocalLightStatus } from "@/types";
import type { EnhancementOptions, EnhancementPreset } from "@/types/ai";

export type PolishReadiness = "works" | "turn_on" | "needs_provider";

export interface PolishReadinessInput {
  aiEnabled: boolean;
  polishReady?: boolean;
  preset: EnhancementPreset;
  localLight?: LocalLightStatus | null;
  keepWords?: boolean;
  finalTextLanguage?: string;
  transcriptionTask?: AppSettings["transcription_task"];
}

/**
 * Mirrors local_polish::light::standalone_ready. An installed Local Light is a
 * Polish source only when it can actually do the safe Clean pass right now.
 */
export function localLightCanRunClean(input: {
  polishReady?: boolean;
  localLight?: LocalLightStatus | null;
  keepWords?: boolean;
  finalTextLanguage?: string;
  transcriptionTask?: AppSettings["transcription_task"];
}): boolean {
  const status = input.localLight;
  return Boolean(
    status?.supported &&
      status.enabled &&
      status.state.state === "ready" &&
      !input.polishReady &&
      !input.keepWords &&
      (input.finalTextLanguage ?? "same_as_transcript") === "same_as_transcript" &&
      (input.transcriptionTask ?? "transcribe") === "transcribe",
  );
}

/** One shared answer for Home, tray/menu behavior, and the Polish screen. */
export function resolvePolishReadiness(input: PolishReadinessInput): PolishReadiness {
  const polishReady = Boolean(input.polishReady);
  const localLightReady = localLightCanRunClean(input);
  const polishOn = input.preset !== "PersonalDictation";

  if (polishOn && ((input.aiEnabled && polishReady) || localLightReady)) return "works";
  if (polishReady || localLightReady) return "turn_on";
  return "needs_provider";
}

interface PolishReadinessSnapshot {
  aiEnabled: boolean;
  polishReady?: boolean;
  preset: EnhancementPreset;
  localLight: LocalLightStatus | null;
}

async function loadPolishSnapshot(): Promise<PolishReadinessSnapshot> {
  const [aiResponse, enhancementOptions, localLight] = await Promise.all([
    invoke<AISettingsResponse>("get_ai_settings"),
    invoke<EnhancementOptions>("get_enhancement_options"),
    invoke<LocalLightStatus>("get_local_light_status").catch(() => null),
  ]);
  const aiSettings = normalizeAISettings(aiResponse);
  return {
    aiEnabled: aiSettings.enabled,
    polishReady: aiSettings.polishReady,
    preset: enhancementOptions.preset,
    localLight,
  };
}

/**
 * `"works"` only when the next dictation can really be polished. Subscribes
 * to Polish lifecycle events so Home cannot drift from Polish.
 */
export function usePolishCanRun() {
  const { settings } = useSettings();
  const [snapshot, setSnapshot] = useState<PolishReadinessSnapshot | null>(null);
  const snapshotRef = useRef<PolishReadinessSnapshot | null>(null);
  const [tick, setTick] = useState(0);
  const reload = useCallback(() => setTick((value) => value + 1), []);

  useEffect(() => {
    let active = true;
    loadPolishSnapshot()
      .then((next) => {
        if (!active) return;
        snapshotRef.current = next;
        setSnapshot(next);
      })
      .catch(() => {
        if (!active) return;
        snapshotRef.current = null;
        setSnapshot(null);
      });
    return () => {
      active = false;
    };
  }, [tick]);
  useTauriEvent("polish-options-changed", reload);
  useTauriEvent("ai-enabled-changed", reload);
  // Apply delivery-state updates directly from the event payload instead of
  // re-invoking get_local_light_status (which refreshes disk state and would
  // loop on any duplicate event or flood IPC on download progress ticks).
  useTauriEvent<LocalLightDeliveryState | null | undefined>(
    "local-light-delivery-changed",
    (nextState) => {
      if (!nextState || typeof nextState.state !== "string") {
        reload();
        return;
      }
      const current = snapshotRef.current;
      if (!current) return;
      if (!current.localLight) {
        if (nextState.state === "ready") reload();
        return;
      }
      if (current.localLight.state.state === nextState.state) return;
      const next: PolishReadinessSnapshot = {
        ...current,
        localLight: { ...current.localLight, state: nextState },
      };
      snapshotRef.current = next;
      setSnapshot(next);
    },
  );

  return useMemo(() => {
    if (!snapshot) return null;
    return resolvePolishReadiness({
      aiEnabled: snapshot.aiEnabled,
      polishReady: snapshot.polishReady,
      preset: snapshot.preset,
      localLight: snapshot.localLight,
      // Until the shared settings read arrives, do not claim Local Light can run;
      // its keep-words and final-language limits may be unknown.
      keepWords: settings ? settings.polish_keep_words : true,
      finalTextLanguage: settings?.final_text_language,
      transcriptionTask: settings?.transcription_task,
    });
  }, [settings, snapshot]);
}
