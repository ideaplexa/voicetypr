import { resolveProviderCapability, type ProviderCapabilityReport } from "@/lib/providerCapability";
import type { SpeechModelEngine } from "@/types";
import { useEffect, useState } from "react";

/**
 * The backend's answer for this model, or `null` while unknown so callers keep
 * their own default. An answer for a previous model is never returned.
 */
export function useProviderCapability(
  engine: SpeechModelEngine | null,
  model: string,
): ProviderCapabilityReport | null {
  const key = `${engine}:${model}`;
  const [answer, setAnswer] = useState<{
    key: string;
    report: ProviderCapabilityReport | null;
  } | null>(null);

  useEffect(() => {
    if (!engine) return;
    let active = true;
    void resolveProviderCapability({ engine, model }).then((report) => {
      if (active) setAnswer({ key: `${engine}:${model}`, report });
    });
    return () => {
      active = false;
    };
  }, [engine, model]);

  return answer?.key === key ? answer.report : null;
}
