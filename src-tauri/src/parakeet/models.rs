#![allow(dead_code)]

use once_cell::sync::Lazy;

use crate::model_lifecycle::{ModelLifecycle, ModelSuccessor, PARAKEET_ULTRA_SUCCESSOR};

use super::pins::{
    ParakeetModelPin, COHERE_FULL_F16_PIN, COHERE_FULL_Q8_PIN, COHERE_NANO_F16_LEGACY_PIN,
    COHERE_NANO_F16_PIN, COHERE_NANO_Q8_LEGACY_PIN, COHERE_NANO_Q8_PIN,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParakeetModelKind {
    TdtV2,
    TdtV3,
    TdtUltra,
    UnifiedEnglish640,
    NemotronMultilingual1120,
    CohereTranscribe2Nano8bit,
    CohereTranscribe2NanoFull,
    CohereTranscribe2Full8bit,
    CohereTranscribe2Full,
}

impl ParakeetModelKind {
    /// Whether this is a Cohere Transcribe Core ML export.
    pub fn is_cohere(self) -> bool {
        matches!(
            self,
            Self::CohereTranscribe2Nano8bit
                | Self::CohereTranscribe2NanoFull
                | Self::CohereTranscribe2Full8bit
                | Self::CohereTranscribe2Full
        )
    }

    /// Whether this is a compact Cohere Transcribe Core ML export.
    pub fn is_cohere_nano(self) -> bool {
        matches!(
            self,
            Self::CohereTranscribe2Nano8bit | Self::CohereTranscribe2NanoFull
        )
    }

    /// Whether the sidecar can decode this model while the user speaks.
    pub fn has_streaming_decode(self) -> bool {
        !self.is_cohere() || self.is_cohere_nano()
    }
}

/// Labels remain available for saved selections even after their files disappear.
pub(crate) fn display_label(id: &str) -> &str {
    AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == id)
        .map_or(id, |model| model.display_name)
}

pub(crate) fn is_v3_family(model: &str) -> bool {
    matches!(model, "parakeet-ultra" | "parakeet-tdt-0.6b-v3")
}

/// Whether a catalog model can feed the desktop live preview. Unknown ids keep
/// the engine's historical answer, as `model_streams` does.
pub fn model_supports_live_preview(id: &str) -> bool {
    AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == id)
        .is_none_or(|model| model.kind.has_streaming_decode())
}

/// Whether a catalog model is eligible for LAN full-duplex streaming. Cohere's
/// local Nano preview is deliberately excluded: remote streaming has no
/// tentative-only transport contract for it.
pub fn model_streams(id: &str) -> bool {
    AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == id)
        .is_none_or(|model| model.kind.has_streaming_decode() && !model.kind.is_cohere())
}

pub fn is_cohere_nano_model(id: &str) -> bool {
    AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == id)
        .is_some_and(|model| model.kind.is_cohere_nano())
}

pub fn is_cohere_2b_model(id: &str) -> bool {
    AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == id)
        .is_some_and(|model| model.kind.is_cohere() && !model.kind.is_cohere_nano())
}

/// The languages Cohere Transcribe 2 transcribes (its model card).
const COHERE_TRANSCRIBE_2_LANGUAGES: &[&str] = &[
    "en", "fr", "de", "es", "it", "pt", "nl", "pl", "el", "ar", "ja", "zh", "vi", "ko",
];

const COHERE_TRANSCRIBE_2_Q8_FILES: &[ParakeetModelFile] = &[
    ParakeetModelFile {
        filename: "cohere_encoder_v3.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_cross_kv.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_alignment_head.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "alignment_tokenizer.json",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "vocab.json",
        alternate: None,
    },
];

const COHERE_TRANSCRIBE_2_NANO_F16_FILES: &[ParakeetModelFile] = &[
    ParakeetModelFile {
        filename: "cohere_encoder_v3.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_cross_kv.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_alignment_head.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "alignment_tokenizer.json",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "vocab.json",
        alternate: None,
    },
];

const COHERE_TRANSCRIBE_2_FULL_FILES: &[ParakeetModelFile] = &[
    ParakeetModelFile {
        filename: "cohere_encoder.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc",
        alternate: None,
    },
    ParakeetModelFile {
        filename: "vocab.json",
        alternate: None,
    },
];

#[derive(Debug, Clone)]
pub struct ParakeetModelFile {
    pub filename: &'static str,
    /// A file FluidAudio may download in place of `filename`; either one
    /// completes the model.
    pub alternate: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct ParakeetModelDefinition {
    pub id: &'static str,
    pub display_name: &'static str,
    pub repo_id: &'static str,
    pub cache_subdir: &'static str,
    pub description: &'static str,
    pub languages: &'static [&'static str],
    pub recommended: bool,
    pub speed_score: u8,
    pub accuracy_score: u8,
    pub files: &'static [ParakeetModelFile],
    /// Exact current Core ML generation used by macOS Cohere cache checks.
    pub pin: Option<ParakeetModelPin>,
    /// Earlier generation that still counts as a complete offline install.
    pub legacy_pin: Option<ParakeetModelPin>,
    pub estimated_size: u64,
    pub kind: ParakeetModelKind,
    /// If true, this model has additional restrictions beyond the base Apple Silicon requirement.
    /// Note: ALL Parakeet models require Apple Silicon (FluidAudio uses Apple Neural Engine).
    /// This flag indicates models that have extra compatibility issues (e.g., V2 SIGFPE crashes).
    pub apple_silicon_only: bool,
    pub lifecycle: ModelLifecycle,
    pub successor: Option<ModelSuccessor>,
}

/// Check if running on Apple Silicon (aarch64)
pub fn is_apple_silicon() -> bool {
    std::env::consts::ARCH == "aarch64"
}

/// Get available models for the current architecture.
///
/// **Important**: FluidAudio ASR requires Apple Silicon (Apple Neural Engine).
/// On Intel Macs, this returns an empty vector because FluidAudio throws
/// `ASRError.unsupportedPlatform` at runtime for ALL Parakeet models.
///
/// Intel Mac users should use Whisper models instead (CPU-only mode).
pub fn get_available_models() -> Vec<&'static ParakeetModelDefinition> {
    let arch = std::env::consts::ARCH;

    // FluidAudio ASR requires Apple Silicon - no Parakeet models work on Intel Macs
    // FluidAudio throws ASRError.unsupportedPlatform("Parakeet models require Apple Silicon")
    if !is_apple_silicon() {
        log::debug!(
            "Parakeet unavailable on Intel Mac - FluidAudio requires Apple Neural Engine (arch: {})",
            arch
        );
        return vec![];
    }

    // On Apple Silicon, return all available models
    AVAILABLE_MODELS.iter().collect()
}

/// Catalog policy kept independent of cfg so every target can test Windows exposure.
pub fn catalog_for_platform(os: &str, arch: &str) -> Vec<&'static ParakeetModelDefinition> {
    catalog_with_cpu(os, arch, crate::onnx_runtime::require_cpu)
}

/// Use the execution admission policy before exposing Windows models, even for
/// download or saved-selection lookup. Other platforms never run this check.
pub(crate) fn catalog_with_cpu(
    os: &str,
    arch: &str,
    require_cpu: impl FnOnce() -> Result<(), &'static str>,
) -> Vec<&'static ParakeetModelDefinition> {
    if os == "windows" && arch == "x86_64" && require_cpu().is_err() {
        return vec![];
    }
    match (os, arch) {
        ("macos", "aarch64") => AVAILABLE_MODELS.iter().collect(),
        ("windows", "x86_64") => windows_onnx_catalog(|id| {
            super::onnx::download::model(id).is_some_and(|onnx| onnx.is_available())
        }),
        _ => vec![],
    }
}

/// A Windows model is listed once something for it is published (MOI-1455).
fn windows_onnx_catalog(published: impl Fn(&str) -> bool) -> Vec<&'static ParakeetModelDefinition> {
    [Lazy::force(&ONNX_V3), Lazy::force(&ONNX_ULTRA)]
        .into_iter()
        .filter(|definition| published(definition.id))
        .collect()
}

pub static ONNX_V3: Lazy<ParakeetModelDefinition> = Lazy::new(|| {
    let mut model = onnx_row(&super::onnx::download::V3);
    model.description = "Local CPU transcription with automatic language detection";
    model
});

/// Parakeet Ultra on Windows keeps the Mac row's name and description; its
/// ONNX export uses the V3 frontend and chunking.
pub static ONNX_ULTRA: Lazy<ParakeetModelDefinition> =
    Lazy::new(|| onnx_row(&super::onnx::download::ULTRA));

fn onnx_row(onnx: &super::onnx::download::OnnxModel) -> ParakeetModelDefinition {
    let mut model = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == onnx.id)
        .expect("every ONNX model has a catalog definition")
        .clone();
    model.repo_id = onnx
        .current()
        .map_or("", |release| release.published.repository);
    model.files = &[];
    model.estimated_size = onnx.size();
    // Windows Parakeet V3 stays active until Ultra is benchmarked in German
    // and Spanish there; the Mac catalog row leaves soon.
    model.lifecycle = ModelLifecycle::Active;
    model.successor = None;
    model
}

// Parakeet models using Swift/FluidAudio sidecar
// These models are macOS-only and use Apple Neural Engine for acceleration
pub static AVAILABLE_MODELS: Lazy<Vec<ParakeetModelDefinition>> = Lazy::new(|| {
    vec![
        ParakeetModelDefinition {
            id: "parakeet-tdt-0.6b-v3",
            display_name: "Parakeet V3",
            repo_id: "FluidInference/parakeet-tdt-0.6b-v3-coreml",
            cache_subdir: "parakeet-tdt-0.6b-v3",
            description: "Native Swift transcription using Apple Neural Engine",
            languages: &[
                "en", "es", "fr", "de", "bg", "hr", "cs", "da", "nl", "et", "fi", "el", "hu", "it",
                "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "sv", "ru", "uk",
            ],
            recommended: true,
            speed_score: 9,
            accuracy_score: 9,
            files: &[
                ParakeetModelFile {
                    filename: "Preprocessor.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "JointDecisionv3.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                    alternate: None,
                },
            ],
            pin: None,
            legacy_pin: None,
            estimated_size: 483_257_283,
            kind: ParakeetModelKind::TdtV3,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::LeavingSoon,
            successor: Some(PARAKEET_ULTRA_SUCCESSOR),
        },
        ParakeetModelDefinition {
            id: "parakeet-ultra",
            display_name: "Parakeet Ultra",
            repo_id: "FluidInference/parakeet-ultra-coreml",
            cache_subdir: "voicetypr/parakeet-ultra",
            description: "Parakeet V3 retrained by Moondream for higher accuracy",
            languages: &[
                "en", "es", "fr", "de", "bg", "hr", "cs", "da", "nl", "et", "fi", "el", "hu", "it",
                "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "sv", "ru", "uk",
            ],
            recommended: true,
            speed_score: 9,
            accuracy_score: 10,
            files: &[
                ParakeetModelFile {
                    filename: "Preprocessor.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "JointDecisionv3.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                    alternate: None,
                },
            ],
            pin: None,
            legacy_pin: None,
            estimated_size: 632_162_964,
            kind: ParakeetModelKind::TdtUltra,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::Active,
            successor: None,
        },
        ParakeetModelDefinition {
            id: "parakeet-tdt-0.6b-v2",
            display_name: "Parakeet V2 (English)",
            repo_id: "FluidInference/parakeet-tdt-0.6b-v2-coreml",
            cache_subdir: "parakeet-tdt-0.6b-v2",
            description: "Native Swift transcription optimized for English",
            languages: &["en"],
            recommended: false,
            speed_score: 9,
            accuracy_score: 8,
            files: &[
                ParakeetModelFile {
                    filename: "Preprocessor.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "JointDecision.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                    alternate: None,
                },
            ],
            pin: None,
            legacy_pin: None,
            estimated_size: 464_413_291,
            kind: ParakeetModelKind::TdtV2,
            apple_silicon_only: true,
            lifecycle: ModelLifecycle::Retired,
            successor: None,
        },
        ParakeetModelDefinition {
            id: "parakeet-unified-640ms",
            display_name: "Parakeet Unified (English)",
            repo_id: "FluidInference/parakeet-unified-en-0.6b-coreml",
            cache_subdir: "parakeet-unified-en-0.6b",
            description: "Native English streaming with punctuation and capitalization",
            languages: &["en"],
            recommended: false,
            speed_score: 9,
            accuracy_score: 10,
            files: &[
                ParakeetModelFile {
                    filename: "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "parakeet_unified_decoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "parakeet_unified_joint_decision_single_step.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "vocab.json",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "metadata.json",
                    alternate: None,
                },
            ],
            pin: None,
            legacy_pin: None,
            estimated_size: 608_531_819,
            kind: ParakeetModelKind::UnifiedEnglish640,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::LeavingSoon,
            successor: Some(PARAKEET_ULTRA_SUCCESSOR),
        },
        ParakeetModelDefinition {
            id: "nemotron-multilingual-1120ms",
            display_name: "Nemotron 3.5",
            repo_id: "FluidInference/Nemotron-3.5-ASR-Streaming-Multilingual-0.6b-CoreML",
            cache_subdir: "nemotron-multilingual/multilingual/1120ms",
            description: "Native multilingual streaming with language detection",
            // The 32 locales NVIDIA's model card lists as transcribing out of the
            // box (transcription-ready and broad-coverage tiers), as bare codes.
            // Adaptation-ready locales need fine-tuning and are left out.
            languages: &[
                "en", "ar", "bg", "cs", "da", "de", "es", "et", "fi", "fr", "hi", "hr", "hu", "it",
                "ja", "ko", "nl", "no", "pl", "pt", "ro", "ru", "sk", "sv", "tr", "uk", "vi", "zh",
            ],
            recommended: false,
            speed_score: 8,
            accuracy_score: 9,
            files: &[
                ParakeetModelFile {
                    filename: "preprocessor.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "encoder.mlmodelc",
                    alternate: Some("encoder_v2.mlmodelc"),
                },
                ParakeetModelFile {
                    filename: "decoder.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "joint.mlmodelc",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "tokenizer.json",
                    alternate: None,
                },
                ParakeetModelFile {
                    filename: "metadata.json",
                    alternate: None,
                },
            ],
            pin: None,
            legacy_pin: None,
            estimated_size: 665_000_000,
            kind: ParakeetModelKind::NemotronMultilingual1120,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::LeavingSoon,
            successor: Some(PARAKEET_ULTRA_SUCCESSOR),
        },
        ParakeetModelDefinition {
            id: "cohere-transcribe-2-nano-8bit",
            display_name: "Cohere Transcribe 2 Nano (8-bit)",
            repo_id: "FluidInference/cohere-transcribe-2.0-nano-coreml",
            cache_subdir: "voicetypr/cohere-transcribe-2.0-nano/q8",
            description: "Cohere's compact multilingual model, 8-bit, tentative live preview",
            languages: COHERE_TRANSCRIBE_2_LANGUAGES,
            recommended: true,
            speed_score: 7,
            accuracy_score: 10,
            files: COHERE_TRANSCRIBE_2_Q8_FILES,
            pin: Some(COHERE_NANO_Q8_PIN),
            legacy_pin: Some(COHERE_NANO_Q8_LEGACY_PIN),
            estimated_size: 509_944_000,
            kind: ParakeetModelKind::CohereTranscribe2Nano8bit,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::Active,
            successor: None,
        },
        ParakeetModelDefinition {
            id: "cohere-transcribe-2-nano-full",
            display_name: "Cohere Transcribe 2 Nano (full)",
            repo_id: "FluidInference/cohere-transcribe-2.0-nano-coreml",
            cache_subdir: "voicetypr/cohere-transcribe-2.0-nano/f16",
            description:
                "Cohere's compact multilingual model, full precision, tentative live preview",
            languages: COHERE_TRANSCRIBE_2_LANGUAGES,
            recommended: false,
            speed_score: 7,
            accuracy_score: 10,
            files: COHERE_TRANSCRIBE_2_NANO_F16_FILES,
            pin: Some(COHERE_NANO_F16_PIN),
            legacy_pin: Some(COHERE_NANO_F16_LEGACY_PIN),
            estimated_size: 942_521_796,
            kind: ParakeetModelKind::CohereTranscribe2NanoFull,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::Retired,
            successor: None,
        },
        ParakeetModelDefinition {
            id: "cohere-transcribe-2-8bit",
            display_name: "Cohere Transcribe 2 (8-bit)",
            repo_id: "ideaplexa/cohere-transcribe-2.0-coreml-voicetypr",
            cache_subdir: "voicetypr/cohere-transcribe-2.0/q8",
            description: "Cohere's full 2B multilingual model, 8-bit, no live preview",
            languages: COHERE_TRANSCRIBE_2_LANGUAGES,
            recommended: false,
            speed_score: 6,
            accuracy_score: 10,
            files: COHERE_TRANSCRIBE_2_Q8_FILES,
            pin: Some(COHERE_FULL_Q8_PIN),
            legacy_pin: None,
            estimated_size: 2_262_420_058,
            kind: ParakeetModelKind::CohereTranscribe2Full8bit,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::Active,
            successor: None,
        },
        ParakeetModelDefinition {
            id: "cohere-transcribe-2-full",
            display_name: "Cohere Transcribe 2 (full)",
            repo_id: "FluidInference/cohere-transcribe-2.0-coreml",
            cache_subdir: "voicetypr/cohere-transcribe-2.0/f16",
            description:
                "Cohere's full 2B multilingual model, full precision (FP16), no live preview",
            languages: COHERE_TRANSCRIBE_2_LANGUAGES,
            recommended: false,
            speed_score: 5,
            accuracy_score: 10,
            files: COHERE_TRANSCRIBE_2_FULL_FILES,
            pin: Some(COHERE_FULL_F16_PIN),
            legacy_pin: None,
            estimated_size: 4_255_175_806,
            kind: ParakeetModelKind::CohereTranscribe2Full,
            apple_silicon_only: false,
            lifecycle: ModelLifecycle::Retired,
            successor: None,
        },
    ]
});

#[cfg(test)]
mod tests;
