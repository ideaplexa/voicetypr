import type { SpeechModelEngine } from "@/types";

// Truthful per-engine delivery, mirroring the backend's EngineStreamCapabilities:
// Soniox, Deepgram, Muse and AssemblyAI stream words while you speak; OpenAI,
// Groq, Cohere and Gemini transcribe the file after you stop. AssemblyAI's
// realtime models only cover six languages (commands/audio_cloud_ws.rs).
const LIVE_ENGINES: readonly SpeechModelEngine[] = ["soniox", "deepgram", "muse"];

export function cloudCapabilityLabel(engine: SpeechModelEngine): string {
  if (engine === "assemblyai") return "Live in 6 languages · File";
  if (LIVE_ENGINES.includes(engine)) return "Live · File";
  return "After you stop · File";
}
