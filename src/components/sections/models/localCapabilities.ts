import type { ModelInfo } from "@/types";

/**
 * Truthful local delivery, mirroring EngineStreamCapabilities and the Parakeet
 * catalog: Whisper, Parakeet (including Windows ONNX V3 and Ultra), and macOS
 * Cohere Transcribe 2 Nano decode while you speak; Cohere Transcribe 2 Full
 * finishes after you stop.
 */
export function localDeliveryLabel(
  name: string,
  model: ModelInfo,
  state: { nanoMetalPilot?: boolean } = {},
): "Live" | "After you stop" {
  if (model.engine === "whisper") return "Live";
  if (model.engine === "parakeet") {
    if (name === "cohere-transcribe-2-nano-8bit" || name === "cohere-transcribe-2-nano-full") {
      // The Windows CPU pilot (runtime "cpu") has no live preview either.
      return model.runtime === "onnx" ||
        model.runtime === "cpu" ||
        model.update_size != null ||
        state.nanoMetalPilot
        ? "After you stop"
        : "Live";
    }
    // Windows ONNX Parakeet (V3, Ultra) previews like the macOS sidecar models.
    return name.startsWith("cohere-transcribe-2-") ? "After you stop" : "Live";
  }
  return "After you stop";
}
