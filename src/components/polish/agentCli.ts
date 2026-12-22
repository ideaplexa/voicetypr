import type {
  AIProviderConfig,
  AIProviderModel,
  AgentCliProbe,
  AgentCliProbeState,
} from "@/types/providers";
import type { AISettings } from "@/types/ai";
import { humanizeModelId } from "@/lib/model-display";
export type AISettingsResponse = Omit<
  AISettings,
  "modelsByProvider" | "reasoningByProvider" | "fastModeByProvider"
> & {
  modelsByProvider?: Record<string, string>;
  reasoningByProvider?: Record<string, string>;
  fastModeByProvider?: Record<string, boolean>;
  aiModelNeedsReselection?: boolean;
};

export const normalizeAISettings = (settings: AISettingsResponse): AISettings => ({
  ...settings,
  modelsByProvider: settings.modelsByProvider ?? {},
  reasoningByProvider: settings.reasoningByProvider ?? {},
  fastModeByProvider: settings.fastModeByProvider ?? {},
});

export const providerSupportsReasoning = (provider: AIProviderConfig) =>
  provider.supports_reasoning ?? provider.supportsReasoning ?? false;

export const formatModelCost = (model: AIProviderModel) => {
  if (model.costInput == null && model.costOutput == null) {
    return null;
  }
  const input = model.costInput == null ? "?" : `$${model.costInput}`;
  const output = model.costOutput == null ? "?" : `$${model.costOutput}`;
  return `${input}/${output}`;
};

export const modelMatchesQuery = (model: AIProviderModel, query: string) =>
  model.id.toLowerCase().includes(query) ||
  model.name.toLowerCase().includes(query) ||
  Boolean(model.sourceProvider?.toLowerCase().includes(query));

/// Subscription-authenticated local coding CLIs.
const AGENT_CLI_PROVIDER_IDS = [
  "claude-code",
  "pi",
  "omp",
  "codex",
  "opencode",
  "fx",
  "agy",
] as const;

const CLAUDE_CODE_MODELS: AIProviderModel[] = [
  {
    id: "",
    name: "Default",
    recommended: true,
    sourceProvider: null,
    cliDefault: true,
  },
  {
    id: "haiku",
    name: "Haiku",
    recommended: false,
    sourceProvider: null,
    cliDefault: false,
  },
  {
    id: "sonnet",
    name: "Sonnet",
    recommended: false,
    sourceProvider: null,
    cliDefault: false,
  },
  {
    id: "opus",
    name: "Opus",
    recommended: false,
    sourceProvider: null,
    cliDefault: false,
  },
];

export const AGENT_CLI_DEFAULT_LABEL = "Default";

const fallbackAgentCliDefault = (_providerId: string): AIProviderModel => ({
  id: "",
  name: AGENT_CLI_DEFAULT_LABEL,
  recommended: true,
  cliDefault: true,
});

export const isAgentCliProvider = (providerId: string): boolean =>
  (AGENT_CLI_PROVIDER_IDS as readonly string[]).includes(providerId);

/** Models shown in the picker, with a runnable fallback while CLI discovery is empty. */
export const displayModelsForProvider = (
  providerId: string,
  models: AIProviderModel[],
  probe?: AgentCliProbe,
): AIProviderModel[] => {
  if (!isAgentCliReady(probe) || models.length > 0) return models;
  if (providerId === "claude-code") return CLAUDE_CODE_MODELS;
  return isAgentCliProvider(providerId) ? [fallbackAgentCliDefault(providerId)] : models;
};

export const CLI_DEFAULT_MODEL_VALUE = "__voicetypr_cli_default__";

export const toModelSelectValue = (modelId: string) =>
  modelId === "" ? CLI_DEFAULT_MODEL_VALUE : modelId;

export const fromModelSelectValue = (modelId: string) =>
  modelId === CLI_DEFAULT_MODEL_VALUE ? "" : modelId;

export interface ModelPickerItem {
  value: string;
  label: string;
  qualifiedId: string;
  model: AIProviderModel;
}

export interface ModelPickerGroup {
  value: string;
  items: ModelPickerItem[];
}

export const qualifyModelId = (providerId: string, modelId: string) =>
  modelId
    ? modelId.includes("/")
      ? modelId
      : `${providerId}/${modelId}`
    : `${providerId}/default`;

export const shortModelName = (modelId: string, fallbackName?: string) => {
  if (fallbackName && !fallbackName.includes("/")) {
    return fallbackName;
  }
  const shortId = modelId.includes("/") ? modelId.slice(modelId.lastIndexOf("/") + 1) : modelId;
  return humanizeModelId(shortId || modelId);
};

export const defaultAgentCliReasoning = (providerId: string) =>
  providerId === "pi" || providerId === "omp" ? "off" : providerId === "codex" ? "medium" : "low";

export const formatAgentCliReasoning = (providerId: string, reasoning: string) =>
  providerId === "claude-code" ? `Effort ${reasoning}` : `Thinking ${reasoning}`;

export const formatReasoningLevel = (reasoning: string) =>
  reasoning.charAt(0).toUpperCase() + reasoning.slice(1);

export const getAgentCliProbeState = (probe?: AgentCliProbe): AgentCliProbeState =>
  probe?.state ?? "missing";

export const isAgentCliReady = (probe?: AgentCliProbe): boolean =>
  getAgentCliProbeState(probe) === "ready";

export const isDefaultAgentCliModel = (model: AIProviderModel) =>
  Boolean(model.cliDefault) || model.id === "";

/** Asked only when a provider offers no default to use instead of the saved model. */
export const CHOOSE_LATEST_MODEL = "Choose one of the latest models in Polish settings.";

/** Agent CLIs whose saved model Polish resolves against the CLI's own list before running. */
const RESOLVED_AGENT_CLIS = ["pi", "omp"];

/** pi/omp listed their models but reported no default Polish can use. */
export const cliDefaultUnavailable = (providerId: string, offered: AIProviderModel[]) =>
  RESOLVED_AGENT_CLIS.includes(providerId) &&
  offered.some((model) => !isDefaultAgentCliModel(model)) &&
  !offered.some(isDefaultAgentCliModel);

/** Prefer recommended && smallFast → smallFast → recommended → first model. */
export const selectFastDefaultModel = (offered: AIProviderModel[]): AIProviderModel | null =>
  offered.find((model) => model.recommended && model.smallFast) ??
  offered.find((model) => model.smallFast) ??
  offered.find((model) => model.recommended) ??
  offered[0] ??
  null;

/**
 * The model the picker shows, matching what Polish runs: the saved one while the provider still
 * lists it, else the provider's current default (for cloud providers: first recommended, matching
 * Rust `catalog::resolve_model`, while keeping empty `saved` empty until a model is picked; for
 * pi/omp, their own default when they report a usable one). Null means pi/omp have no model to
 * run, so the user chooses one of the latest. Anything else keeps the saved model.
 */
export const currentModelFor = (providerId: string, saved: string, offered: AIProviderModel[]): string | null => {
  const agentCli = isAgentCliProvider(providerId);
  if (providerId === "custom" || (agentCli && !RESOLVED_AGENT_CLIS.includes(providerId))) return saved;
  const listed = offered.filter((model) => !isDefaultAgentCliModel(model));
  if (listed.length === 0 || (saved && listed.some((model) => model.id === saved))) return saved;
  if (cliDefaultUnavailable(providerId, offered)) return null;
  if (!saved) return saved;
  const latest = agentCli
    ? offered.find(isDefaultAgentCliModel)
    : listed.find((model) => model.recommended);
  return latest ? latest.id : saved;
};

export { CLAUDE_CODE_MODELS, fallbackAgentCliDefault };
