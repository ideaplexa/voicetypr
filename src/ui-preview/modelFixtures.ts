import type { ModelInfo } from "@/types";

const PARAKEET_LANGUAGES: Record<string, readonly string[]> = {
  "parakeet-tdt-0.6b-v3": ["en", "es", "fr", "de", "bg", "hr", "cs", "da", "nl", "et", "fi", "el", "hu", "it", "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "sv", "ru", "uk"],
  "parakeet-ultra": ["en", "es", "fr", "de", "bg", "hr", "cs", "da", "nl", "et", "fi", "el", "hu", "it", "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "sv", "ru", "uk"],
  "parakeet-tdt-0.6b-v2": ["en"],
  "parakeet-unified-640ms": ["en"],
  "nemotron-multilingual-1120ms": ["en", "ar", "bg", "cs", "da", "de", "es", "et", "fi", "fr", "hi", "hr", "hu", "it", "ja", "ko", "nl", "no", "pl", "pt", "ro", "ru", "sk", "sv", "tr", "uk", "vi", "zh"],
  "cohere-transcribe-2-nano-8bit": ["en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko"],
  "cohere-transcribe-2-nano-full": ["en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko"],
  "cohere-transcribe-2-full": ["en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko"],
};

export const demoModels: ModelInfo[] = [
  ...([
    ["parakeet-tdt-0.6b-v3", "Parakeet V3", "parakeet", true, true, 500_000_000, 9, 9],
    ["parakeet-ultra", "Parakeet Ultra", "parakeet", true, false, 632_162_964, 9, 10],
    ["parakeet-tdt-0.6b-v2", "Parakeet V2 (English)", "parakeet", false, false, 480_000_000, 9, 8],
    ["parakeet-unified-640ms", "Parakeet Unified (English)", "parakeet", false, false, 620_000_000, 9, 10],
    ["nemotron-multilingual-1120ms", "Nemotron 3.5", "parakeet", false, false, 665_000_000, 8, 9],
    ["cohere-transcribe-2-nano-8bit", "Cohere Transcribe 2 Nano (8-bit)", "parakeet", true, false, 529_794_507, 7, 10],
    ["cohere-transcribe-2-nano-full", "Cohere Transcribe 2 Nano (full)", "parakeet", false, false, 887_044_372, 7, 10],
    ["cohere-transcribe-2-full", "Cohere Transcribe 2 (full)", "parakeet", false, false, 4_255_175_806, 5, 10],
    ["base.en", "Base (English)", "whisper", false, true, 147_964_211, 8, 5],
    ["small.en", "Small (English)", "whisper", false, false, 487_614_201, 7, 6],
    ["large-v3-turbo", "Large v3 Turbo", "whisper", false, false, 1_624_555_275, 7, 9],
    ["large-v3", "Large v3", "whisper", false, false, 3_095_033_483, 2, 9],
  ] as const).map(([name, display_name, engine, recommended, downloaded, size, speed_score, accuracy_score]): ModelInfo => ({
    name,
    display_name,
    engine,
    kind: "local",
    recommended,
    downloaded,
    requires_setup: false,
    size,
    url: "",
    sha256: "",
    speed_score,
    accuracy_score,
    // As the Parakeet catalog lists them (parakeet/models.rs); Whisper sends none.
    ...(engine === "parakeet" ? { supported_languages: [...PARAKEET_LANGUAGES[name]] } : {}),
  })),
  // Curated API models mirror the backend catalogs in src-tauri/src/cloud_stt/mod.rs.
  ...([
    ["soniox", "Soniox", [["stt-async-v6", "Soniox v6"]]],
    ["deepgram", "Deepgram", [["nova-3", "Nova 3"], ["nova-2", "Nova 2"]]],
    ["openai", "OpenAI", [["gpt-transcribe", "GPT Transcribe"]]],
    ["groq", "Groq", [["whisper-large-v3-turbo", "Whisper Large v3 Turbo"], ["whisper-large-v3", "Whisper Large v3"]]],
    ["cohere", "Cohere", [["cohere-transcribe-2.0", "Cohere Transcribe 2"], ["cohere-transcribe-2.0-nano", "Cohere Transcribe 2 Nano"]]],
    ["gemini", "Gemini", [["gemini-transcribe-1", "Gemini Transcribe 1"]]],
    ["muse", "Meta Muse", [["muse-voice-transcribe-1.0", "Muse Voice Transcribe 1.0"]]],
    ["assemblyai", "AssemblyAI", [["assemblyai-stt-3-7", "AssemblyAI 3.7"], ["universal-2", "Universal-2"]]],
  ] as const).map(([engine, display_name, models]): ModelInfo => ({
    name: engine,
    display_name,
    engine,
    kind: "cloud",
    recommended: engine === "soniox",
    downloaded: engine === "soniox",
    requires_setup: engine !== "soniox",
    available_models: models.map(([id, modelName]) => ({ id, display_name: modelName })),
  })),
];
