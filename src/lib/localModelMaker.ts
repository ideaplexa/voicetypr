import type { SpeechModelEngine } from "@/types";

/** Who made an on-device model; each value is also a `ProviderBrandIcon` id. */
export type LocalModelMaker = "nvidia" | "moondream" | "cohere" | "openai" | "telegram";

/**
 * The maker of a local catalog model. The engine is not the maker: Core ML runs
 * Cohere Transcribe and Moondream's Parakeet Ultra through the Parakeet engine.
 */
export function localModelMaker(name: string, engine: SpeechModelEngine): LocalModelMaker {
  if (engine === "whisper") return "openai";
  if (engine === "tinyasr") return "telegram";
  if (name === "parakeet-ultra") return "moondream";
  if (name.startsWith("cohere-transcribe-")) return "cohere";
  return "nvidia";
}
