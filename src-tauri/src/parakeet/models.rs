#![allow(dead_code)]

use once_cell::sync::Lazy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParakeetModelKind {
    TdtV2,
    TdtV3,
    UnifiedEnglish640,
    NemotronMultilingual1120,
    Phonon2,
    Phonon25,
}

#[derive(Debug, Clone)]
pub struct ParakeetModelFile {
    pub filename: &'static str,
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
    pub estimated_size: u64,
    pub kind: ParakeetModelKind,
    /// If true, this model has additional restrictions beyond the base Apple Silicon requirement.
    /// Note: ALL Parakeet models require Apple Silicon (FluidAudio uses Apple Neural Engine).
    /// This flag indicates models that have extra compatibility issues (e.g., V2 SIGFPE crashes).
    pub apple_silicon_only: bool,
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

    mac_models(host_macos_major())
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
        ("macos", "aarch64") => mac_models(host_macos_major()),
        ("windows", "x86_64") => vec![&ONNX_V3],
        _ => vec![],
    }
}

fn host_macos_major() -> Option<u32> {
    sysinfo::System::os_version()?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Phonon's compressed encoders use Core ML operations that need macOS 15.
fn mac_models(macos_major: Option<u32>) -> Vec<&'static ParakeetModelDefinition> {
    AVAILABLE_MODELS
        .iter()
        .filter(|model| {
            !matches!(
                model.kind,
                ParakeetModelKind::Phonon2 | ParakeetModelKind::Phonon25
            ) || macos_major.is_none_or(|major| major >= 15)
        })
        .collect()
}

pub static ONNX_V3: Lazy<ParakeetModelDefinition> = Lazy::new(|| {
    let mut model = AVAILABLE_MODELS[0].clone();
    model.repo_id = "istupakov/parakeet-tdt-0.6b-v3-onnx";
    model.description = "Local CPU transcription with automatic language detection";
    model.files = &[];
    // Pinned ONNX manifest: encoder + decoder_joint + vocab.
    model.estimated_size = 670_479_942;
    model
});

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
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "JointDecisionv3.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                },
            ],
            estimated_size: 500_000_000,
            kind: ParakeetModelKind::TdtV3,
            apple_silicon_only: false,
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
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "JointDecision.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                },
            ],
            estimated_size: 480_000_000,
            kind: ParakeetModelKind::TdtV2,
            apple_silicon_only: true,
        },
        ParakeetModelDefinition {
            id: "parakeet-unified-640ms",
            display_name: "Parakeet Unified (English)",
            repo_id: "FluidInference/parakeet-unified-en-0.6b-coreml",
            cache_subdir: "parakeet-unified-en-0.6b",
            description: "Native English streaming with punctuation and capitalization",
            languages: &["en"],
            recommended: true,
            speed_score: 9,
            accuracy_score: 10,
            files: &[
                ParakeetModelFile {
                    filename: "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_unified_decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_unified_joint_decision_single_step.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "vocab.json",
                },
                ParakeetModelFile {
                    filename: "metadata.json",
                },
            ],
            estimated_size: 620_000_000,
            kind: ParakeetModelKind::UnifiedEnglish640,
            apple_silicon_only: false,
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
            recommended: true,
            speed_score: 8,
            accuracy_score: 9,
            files: &[
                ParakeetModelFile {
                    filename: "preprocessor.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "encoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "joint.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "tokenizer.json",
                },
                ParakeetModelFile {
                    filename: "metadata.json",
                },
            ],
            estimated_size: 665_000_000,
            kind: ParakeetModelKind::NemotronMultilingual1120,
            apple_silicon_only: false,
        },
        ParakeetModelDefinition {
            id: "phonon-2",
            display_name: "Phonon 2 (English)",
            repo_id: "FluidInference/phonon-2-coreml",
            cache_subdir: "phonon-2",
            description: "Smaller English model based on Parakeet V3",
            languages: &["en"],
            recommended: false,
            speed_score: 9,
            accuracy_score: 8,
            files: &[
                ParakeetModelFile {
                    filename: "Preprocessor.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "JointDecisionv3.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                },
            ],
            estimated_size: 378_000_000,
            kind: ParakeetModelKind::Phonon2,
            apple_silicon_only: false,
        },
        ParakeetModelDefinition {
            id: "phonon-2.5",
            display_name: "Phonon 2.5",
            repo_id: "Muesli-HQ/phonon-2.5-coreml",
            cache_subdir: "phonon-2.5",
            description: "Smaller 25-language model based on Parakeet V3",
            languages: &[
                "en", "es", "fr", "de", "bg", "hr", "cs", "da", "nl", "et", "fi", "el", "hu", "it",
                "lv", "lt", "mt", "pl", "pt", "ro", "sk", "sl", "sv", "ru", "uk",
            ],
            recommended: false,
            speed_score: 9,
            accuracy_score: 8,
            files: &[
                ParakeetModelFile {
                    filename: "Preprocessor.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Encoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "Decoder.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "JointDecisionv3.mlmodelc",
                },
                ParakeetModelFile {
                    filename: "parakeet_vocab.json",
                },
            ],
            estimated_size: 290_000_000,
            kind: ParakeetModelKind::Phonon25,
            apple_silicon_only: false,
        },
    ]
});

#[cfg(test)]
mod tests {
    use super::{catalog_for_platform, catalog_with_cpu, ParakeetModelKind, AVAILABLE_MODELS};

    #[test]
    fn windows_catalog_is_only_onnx_v3() {
        let models = catalog_with_cpu("windows", "x86_64", || Ok(()));
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "parakeet-tdt-0.6b-v3");
        assert_eq!(models[0].kind, ParakeetModelKind::TdtV3);
        assert_eq!(models[0].languages.len(), 25);
        assert!(models[0].recommended);
        assert_eq!(models[0].estimated_size, 670_479_942);
        assert_eq!(
            models[0].estimated_size,
            super::super::onnx::download::total_size(&super::super::onnx::download::FILES)
        );
        assert!(catalog_for_platform("windows", "aarch64").is_empty());
        assert!(catalog_for_platform("linux", "x86_64").is_empty());
        assert_eq!(
            catalog_for_platform("macos", "aarch64").len(),
            AVAILABLE_MODELS.len()
        );
    }

    #[test]
    fn windows_catalog_and_saved_selection_exclude_cpu_ineligible_models() {
        let denied = catalog_with_cpu("windows", "x86_64", || {
            Err(crate::onnx_runtime::CPU_UNSUPPORTED)
        });
        assert!(denied.is_empty());
        assert!(!denied.iter().any(|m| m.id == "parakeet-tdt-0.6b-v3"));
        // Verify the production entry point uses the existing detector too.
        crate::onnx_runtime::without_cpu(|| {
            assert!(catalog_for_platform("windows", "x86_64").is_empty());
        });
    }

    #[test]
    fn mac_catalog_does_not_use_windows_cpu_admission() {
        assert_eq!(
            catalog_with_cpu("macos", "aarch64", || panic!("Windows-only CPU check")).len(),
            AVAILABLE_MODELS.len()
        );
    }

    #[test]
    fn native_streaming_models_are_in_the_catalog() {
        let unified = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == "parakeet-unified-640ms")
            .expect("Unified model");
        assert_eq!(unified.kind, ParakeetModelKind::UnifiedEnglish640);
        assert_eq!(unified.languages, &["en"]);

        let multilingual = AVAILABLE_MODELS
            .iter()
            .find(|model| model.id == "nemotron-multilingual-1120ms")
            .expect("Nemotron multilingual model");
        assert_eq!(
            multilingual.kind,
            ParakeetModelKind::NemotronMultilingual1120
        );
        assert_eq!(multilingual.languages.first(), Some(&"en"));
        assert_eq!(multilingual.languages.len(), 28);
        assert!(multilingual.languages.contains(&"ja"));
        assert!(multilingual.languages.contains(&"vi"));
        assert!(multilingual.languages.contains(&"no"));
        for undocumented in ["af", "he", "th", "nn", "sw"] {
            assert!(!multilingual.languages.contains(&undocumented));
        }
    }
}
