import type { ModelInfo } from "@/types";

/**
 * Truthful local delivery, mirroring EngineStreamCapabilities and the Parakeet
 * catalog: Whisper and native streaming Parakeet decode while you speak;
 * Cohere Transcribe Core ML exports and Windows ONNX Parakeet finish after you stop.
 */
export function localDeliveryLabel(name: string, model: ModelInfo): "Live" | "After you stop" {
  if (model.engine === "whisper") return "Live";
  if (model.engine === "parakeet") {
    return model.runtime === "onnx" || name.startsWith("cohere-transcribe-2-")
      ? "After you stop"
      : "Live";
  }
  return "After you stop";
}
