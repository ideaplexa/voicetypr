import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { AISettings } from "@/types/ai";

export type PolishReadiness = "works" | "turn_on" | "needs_provider";

/** Read the selected provider's setup and enabled state without checking remote availability. */
export function usePolishCanRun(): PolishReadiness | null {
  const [readiness, setReadiness] = useState<PolishReadiness | null>(null);
  useEffect(() => {
    let active = true;
    void invoke<Pick<AISettings, "polishReady" | "enabled"> | null>("get_ai_settings")
      .then((settings) => {
        if (!active) return;
        setReadiness(!settings?.polishReady ? "needs_provider" : settings.enabled ? "works" : "turn_on");
      })
      .catch(() => { if (active) setReadiness(null); });
    return () => { active = false; };
  }, []);
  return readiness;
}
