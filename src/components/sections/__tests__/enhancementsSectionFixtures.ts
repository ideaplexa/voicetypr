export const baseAISettings = {
  enabled: false,
  provider: "",
  model: "",
  hasApiKey: false,
  modelsByProvider: {},
  reasoningByProvider: {},
  fastModeByProvider: {},
  aiModelNeedsReselection: false,
};

export const enabledAISettings = {
  enabled: true,
  provider: "openai",
  model: "gpt-6.1-sol",
  hasApiKey: true,
  modelsByProvider: {
    openai: "gpt-6.1-sol",
  },
  reasoningByProvider: {},
  fastModeByProvider: {},
  aiModelNeedsReselection: false,
};

export const providerListResponse = [
  {
    id: "openai",
    name: "OpenAI",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "gemini",
    name: "Google Gemini",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "anthropic",
    name: "Anthropic",
    status: "production",
    supportsReasoning: true,
  },
  {
    id: "custom",
    name: "Custom (OpenAI-compatible)",
    status: "production",
    supportsBaseUrl: true,
  },
  {
    id: "groq",
    name: "Groq",
    status: "experimental",
    supportsReasoning: false,
  },
  {
    id: "claude-code",
    name: "Claude Code",
    status: "production",
    supportsReasoning: false,
  },
  { id: "pi", name: "pi", status: "production", supportsReasoning: false },
  {
    id: "omp",
    name: "oh-my-pi",
    status: "production",
    supportsReasoning: false,
  },
  {
    id: "codex",
    name: "Codex",
    status: "production",
    supportsReasoning: false,
  },
  {
    id: "opencode",
    name: "OpenCode",
    status: "production",
    supportsReasoning: false,
  },
  { id: "fx", name: "fx", status: "production", supportsReasoning: false },
  { id: "agy", name: "Antigravity", status: "production", supportsReasoning: false },
];
export const localAgentProviderIds = new Set([
  "claude-code",
  "pi",
  "omp",
  "codex",
  "opencode",
  "fx", "agy",
]);

export const readyLocalLight = {
  supported: true,
  platform: "macos",
  enabled: true,
  published: true,
  state: { state: "ready" },
  download_size: 580_000_000,
  model_size: 562_016_192,
  installed_size: 580_000_000,
};

export const baseAppSettings = {
  hotkey: "CommandOrControl+Shift+Space",
  current_model: "base",
  current_model_engine: "whisper",
  speech_language: "en",
  transcription_task: "transcribe",
  final_text_language: "same_as_transcript",
  theme: "system",
};
