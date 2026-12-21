import { invoke } from "@tauri-apps/api/core";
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
 * Agent CLIs keep their CLI default; cloud providers prefer recommended && smallFast →
 * smallFast → recommended → first model.
 */
export async function resolveFastRecommendedModel(
  providerId: string,
  getDisplayModels: (providerId: string) => AIProviderModel[],
  fetchModels: (providerId: string) => Promise<AIProviderModel[]>,
): Promise<AIProviderModel | null> {
  const cachedModels = getDisplayModels(providerId);
  let models = cachedModels;

  if (!cachedModels.some((model) => model.recommended || model.smallFast)) {
    const fetchedModels = await fetchModels(providerId);
    models = fetchedModels?.length > 0 ? fetchedModels : getDisplayModels(providerId);
  }
  if (isAgentCliProvider(providerId)) {
    return models.find((model) => model.cliDefault) ?? fallbackAgentCliDefault(providerId);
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
