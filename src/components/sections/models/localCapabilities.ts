import type { ModelInfo } from "@/types";

/**
 * Truthful local delivery, mirroring EngineStreamCapabilities and the Parakeet
 * catalog: Whisper, native streaming Parakeet, and macOS Cohere Transcribe 2
 * Nano decode while you speak; Cohere Transcribe 2 Full and Windows ONNX
 * Parakeet finish after you stop.
 */
export function localDeliveryLabel(
  name: string,
  model: ModelInfo,
  state: { nanoMetalPilot?: boolean } = {},
): "Live" | "After you stop" {
  if (model.engine === "whisper") return "Live";
  if (model.engine === "parakeet") {
    if (name === "cohere-transcribe-2-nano-8bit" || name === "cohere-transcribe-2-nano-full") {
      return model.runtime === "onnx" || model.update_size != null || state.nanoMetalPilot
        ? "After you stop"
        : "Live";
    }
    return model.runtime === "onnx" || name.startsWith("cohere-transcribe-2-")
      ? "After you stop"
      : "Live";
  }
  return "After you stop";
}
