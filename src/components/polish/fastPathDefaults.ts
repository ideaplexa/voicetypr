import { invoke } from "@tauri-apps/api/core";
import type { Dispatch, SetStateAction } from "react";
import type { AISettings } from "@/types/ai";
import type { AIProviderModel } from "@/types/providers";
import {
  fallbackAgentCliDefault,
  isAgentCliProvider,
  selectFastDefaultModel,
  type AISettingsResponse,
} from "./agentCli";
import { isNativeProvider } from "./nativeProvider";

/**
 * Pick the default model when enabling a provider without an explicit pinned model.
 * Agent CLIs prefer a concrete discovered model so first selection is runnable;
 * their blank CLI-default entry remains the fallback when discovery has none.
 * Cloud providers prefer recommended && smallFast → smallFast → recommended → first model.
 */
export async function resolveFastRecommendedModel(
  providerId: string,
  getDisplayModels: (providerId: string) => AIProviderModel[],
  fetchModels: (providerId: string) => Promise<AIProviderModel[]>,
): Promise<AIProviderModel | null> {
  const cachedModels = getDisplayModels(providerId);
  let models = cachedModels;

  const agentCli = isAgentCliProvider(providerId);
  const hasUsableCachedModel = agentCli
    ? cachedModels.some((model) => model.id !== "")
    : cachedModels.some((model) => model.recommended || model.smallFast);
  if (!hasUsableCachedModel) {
    const fetchedModels = await fetchModels(providerId);
    models = fetchedModels?.length > 0 ? fetchedModels : getDisplayModels(providerId);
  }
  if (agentCli) {
    const concrete = models.filter((model) => model.id !== "");
    return (
      // Polish asks agy for low effort by default; a low-suffixed row is the
      // directly runnable form of that default and avoids tier guessing.
      (providerId === "agy" ? concrete.find((model) => model.id.endsWith("-low")) : undefined) ??
      concrete.find((model) => model.cliDefault) ??
      selectFastDefaultModel(concrete) ??
      models.find((model) => model.cliDefault) ??
      fallbackAgentCliDefault(providerId)
    );
  }

  return selectFastDefaultModel(models);
}

/**
 * Read back the backend-persisted reasoning level for a native provider after
 * a fresh enable so Rust (`catalog::lowest_reasoning_level`) stays the single
 * source of truth and existing saved levels are never overwritten.
 */
export async function fetchPersistedNativeReasoning(
  providerId: string,
): Promise<string | undefined> {
  if (!isNativeProvider(providerId)) return undefined;
  try {
    const response = await invoke<AISettingsResponse>("get_ai_settings_for_provider", {
      provider: providerId,
    });
    return response?.reasoningByProvider?.[providerId];
  } catch {
    return undefined;
  }
}

export function mergePersistedReasoning(
  current: Record<string, string>,
  providerId: string,
  level: string | undefined,
): Record<string, string> {
  return level ? { ...current, [providerId]: level } : current;
}

export async function syncPersistedNativeReasoning(
  providerId: string,
  setAISettings: Dispatch<SetStateAction<AISettings>>,
): Promise<void> {
  if (!providerId) return;
  const level = await fetchPersistedNativeReasoning(providerId);
  if (!level) return;
  setAISettings((prev) => ({
    ...prev,
    reasoningByProvider: mergePersistedReasoning(prev.reasoningByProvider, providerId, level),
  }));
}
