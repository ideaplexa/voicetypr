import type { SpeechModelEngine } from "@/types";
import { invoke } from "@tauri-apps/api/core";

export type DeliveryMode = "live_words" | "live_turns" | "live_preview" | "after_you_stop";

/** Wire shape of `resolve_provider_capability` (`provider_capabilities/command.rs`). */
export interface ProviderCapabilityReport {
  delivery: DeliveryMode;
  vocabulary: "none" | "prompt" | "terms" | "structured" | "acoustic_bias";
  native_cleanup: boolean;
  privacy: "model_improvement_opt_out" | "upload_delete_attempted" | "unknown";
  effective_delivery: DeliveryMode;
  paragraphs_dropped: boolean;
}

interface CapabilityQuery {
  engine: SpeechModelEngine;
  model?: string;
  language?: string;
  paragraphs?: boolean;
  livePreview?: boolean;
}

/** `null` when the app cannot answer (outside Tauri, or a rejected choice). */
export async function resolveProviderCapability(
  query: CapabilityQuery,
): Promise<ProviderCapabilityReport | null> {
  try {
    const report = await invoke<ProviderCapabilityReport | null | undefined>(
      "resolve_provider_capability",
      { ...query },
    );
    return typeof report?.native_cleanup === "boolean" ? report : null;
  } catch {
    return null;
  }
}
