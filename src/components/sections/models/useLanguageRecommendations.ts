import { useTauriEvent } from "@/hooks/useTauriEvent";
import type { PendingLanguage, SwitchSource } from "@/lib/engine-switch";
import type { AppSettings } from "@/types";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

export function useLanguageRecommendations(settings: AppSettings | null, spoken: readonly string[]) {
  const [pending, setPending] = useState<PendingLanguage | null>(null);
  const [recommendation, setRecommendation] = useState<{ key: string; source: SwitchSource | null } | null>(null);
  const version = useRef(0);
  const refreshPending = useCallback(() => {
    const revision = ++version.current;
    void invoke<PendingLanguage | null>("get_pending_language").then((value) => {
      if (revision === version.current) setPending(value ?? null);
    }).catch(() => undefined);
  }, []);
  useEffect(refreshPending, [refreshPending]);
  useTauriEvent("pending-language-changed", refreshPending);
  const key = settings ? JSON.stringify([settings.speech_language, spoken, settings.transcription_acceleration]) : null;
  useEffect(() => {
    if (key === null) return;
    let active = true;
    void invoke<SwitchSource | null>("get_model_recommendation").then((source) => {
      if (active) setRecommendation({ key, source });
    }).catch(() => undefined);
    return () => { active = false; };
  }, [key]);
  return { pending, recommendation: recommendation?.key === key ? recommendation.source : null, refreshPending };
}
