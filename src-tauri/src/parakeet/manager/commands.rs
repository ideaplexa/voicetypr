#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::path::Path;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::parakeet::messages::{ParakeetCommand, ParakeetVocabularyTerm};
use crate::parakeet::models::{ParakeetModelDefinition, ParakeetModelKind};

use super::ParakeetManager;

impl ParakeetManager {
    /// The transcribe request names its model so the sidecar decodes with it
    /// even if another job loaded a different model, or the child was respawned.
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(crate) fn transcribe_command(
        definition: &ParakeetModelDefinition,
        audio_path: &Path,
        language: Option<String>,
        translate: bool,
        custom_vocabulary: Vec<ParakeetVocabularyTerm>,
    ) -> ParakeetCommand {
        ParakeetCommand::Transcribe {
            audio_path: audio_path.to_string_lossy().to_string(),
            model_id: Some(definition.id.to_string()),
            model_version: Some(Self::model_version_for(definition).to_string()),
            language,
            translate_to_english: translate,
            prompt: None,
            use_word_timestamps: Some(true),
            chunk_duration: None,
            overlap_duration: None,
            attention: None,
            local_attention_context: None,
            custom_vocabulary: (!custom_vocabulary.is_empty()).then_some(custom_vocabulary),
        }
    }

    pub(super) fn model_version_for(definition: &ParakeetModelDefinition) -> &'static str {
        match definition.kind {
            ParakeetModelKind::TdtV2 => "v2",
            ParakeetModelKind::TdtV3 => "v3",
            ParakeetModelKind::TdtUltra => "ultra",
            ParakeetModelKind::UnifiedEnglish640 => "unified_640",
            ParakeetModelKind::NemotronMultilingual1120 => "nemotron_multilingual_1120",
            ParakeetModelKind::CohereTranscribe2Nano8bit => "cohere_2_nano_8bit",
            ParakeetModelKind::CohereTranscribe2NanoFull => "cohere_2_nano_full",
            ParakeetModelKind::CohereTranscribe2Full => "cohere_2_full",
        }
    }

    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    pub(super) fn load_model_command(definition: &ParakeetModelDefinition) -> ParakeetCommand {
        let version = Self::model_version_for(definition);
        ParakeetCommand::LoadModel {
            model_id: definition.id.to_string(),
            model_version: Some(version.to_string()),
            force_download: Some(false),
            local_path: None,
            cache_dir: None,
            precision: "bf16".into(),
            attention: "local".into(),
            local_attention_context: 256,
            chunk_duration: Some(120.0),
            overlap_duration: Some(15.0),
            eager_unload: Some(false),
        }
    }
}
