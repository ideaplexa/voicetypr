import type { LocalModelMaker } from "@/lib/localModelMaker";

export interface ModelCredit {
  models: string;
  /** Whose brand mark sits beside the row. */
  brand: LocalModelMaker;
  maker: string;
  licence: string;
  licenceUrl: string;
  sourceUrl: string;
}

const CC_BY_4 = "https://creativecommons.org/licenses/by/4.0/";

export const MODEL_CREDITS: readonly ModelCredit[] = [
  {
    models: "Parakeet V3",
    brand: "nvidia",
    maker: "NVIDIA",
    licence: "CC BY 4.0",
    licenceUrl: CC_BY_4,
    sourceUrl: "https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3",
  },
  {
    models: "Parakeet V2",
    brand: "nvidia",
    maker: "NVIDIA",
    licence: "CC BY 4.0",
    licenceUrl: CC_BY_4,
    sourceUrl: "https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2",
  },
  {
    models: "Parakeet Ultra",
    brand: "moondream",
    maker: "Moondream (M87 Labs), based on NVIDIA Parakeet V3",
    licence: "CC BY 4.0",
    licenceUrl: CC_BY_4,
    sourceUrl: "https://huggingface.co/moondream/parakeet-ultra",
  },
  {
    models: "Parakeet Unified (English)",
    brand: "nvidia",
    maker: "NVIDIA",
    licence: "NVIDIA Open Model License",
    licenceUrl: "https://www.nvidia.com/en-us/agreements/enterprise-software/nvidia-open-model-license/",
    sourceUrl: "https://huggingface.co/nvidia/parakeet-unified-en-0.6b",
  },
  {
    models: "Nemotron 3.5",
    brand: "nvidia",
    maker: "NVIDIA",
    licence: "OpenMDW 1.1",
    licenceUrl: "https://openmdw.ai/license/1-1/",
    sourceUrl: "https://huggingface.co/nvidia/nemotron-3.5-asr-streaming-0.6b",
  },
  {
    models: "Cohere Transcribe 2",
    brand: "cohere",
    maker: "Cohere",
    licence: "Apache 2.0",
    licenceUrl: "https://www.apache.org/licenses/LICENSE-2.0",
    sourceUrl: "https://huggingface.co/CohereLabs/cohere-transcribe-2.0",
  },
  {
    models: "Cohere Transcribe 2 Nano",
    brand: "cohere",
    maker: "Cohere",
    licence: "Apache 2.0",
    licenceUrl: "https://www.apache.org/licenses/LICENSE-2.0",
    sourceUrl: "https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano",
  },
  {
    models: "Training data for the Cohere Transcribe 2 Nano draft head",
    brand: "cohere",
    maker: "LibriSpeech (CC BY 4.0), YODAS (CC BY 4.0) and LibriVox (public domain)",
    licence: "CC BY 4.0",
    licenceUrl: CC_BY_4,
    sourceUrl: "https://www.openslr.org/12",
  },
  {
    models: "Whisper",
    brand: "openai",
    maker: "OpenAI, in whisper.cpp's format",
    licence: "MIT",
    licenceUrl: "https://github.com/openai/whisper/blob/main/LICENSE",
    sourceUrl: "https://huggingface.co/ggerganov/whisper.cpp",
  },
  {
    models: "Whisper Small (Multilingual for Windows)",
    brand: "openai",
    maker: "OpenAI, in whisper.cpp's format",
    licence: "MIT",
    licenceUrl: "https://github.com/openai/whisper/blob/main/LICENSE",
    sourceUrl: "https://huggingface.co/ggerganov/whisper.cpp/blob/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin",
  },
  {
    models: "TinyASR",
    brand: "telegram",
    maker: "Telegram",
    licence: "Apache 2.0",
    licenceUrl: "https://www.apache.org/licenses/LICENSE-2.0",
    sourceUrl: "https://huggingface.co/TelegramMessenger/TinyASR",
  },
];

export const MODEL_CREDITS_CHANGES =
  "Voicetypr downloads converted copies of the Parakeet, Nemotron and Cohere Transcribe 2 models. On Mac, FluidInference provides the Parakeet, Nemotron and Cohere Transcribe 2 Nano Core ML builds. IdeaPlexa quantized and published Cohere’s Transcribe 2.0 (8-bit) Core ML build as ideaplexa/cohere-transcribe-2.0-coreml-voicetypr. On Windows, IdeaPlexa converted and quantized the Parakeet V3 and Parakeet Ultra ONNX builds (ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr and ideaplexa/parakeet-ultra-onnx-u8-voicetypr). Earlier Windows installations of Parakeet V3 from istupakov are still supported. Nothing else is changed. TinyASR packs are downloaded from Telegram's Hugging Face page, unchanged.";
