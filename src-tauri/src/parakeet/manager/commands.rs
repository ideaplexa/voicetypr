#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::path::Path;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use crate::parakeet::messages::{ParakeetCommand, ParakeetVocabularyTerm};
use crate::parakeet::models::{ParakeetModelDefinition, ParakeetModelKind};

use super::ParakeetManager;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
impl ParakeetCommand {
    /// Filler removal is an English-only writing preference. Auto-detect,
    /// file/CLI and peer requests must stay verbatim.
    pub(super) fn with_cohere_mode(
        mut self,
        kind: ParakeetModelKind,
        take_generation: Option<u64>,
        remove_fillers: impl FnOnce() -> bool,
    ) -> Self {
        if let Self::Transcribe {
            language,
            clean_mode,
            ..
        } = &mut self
        {
            *clean_mode = (kind.is_cohere()
                && take_generation.is_some()
                && language.as_deref() == Some("en")
                && remove_fillers())
            .then_some(true);
        }
        self
    }

    /// FluidAudio #909 retries blank windows with perturbed audio. The wire
    /// flag controls retries only, including for a speculative first pass.
    pub(crate) fn without_blank_recovery(mut self) -> Self {
        if let Self::Transcribe {
            low_speech_probability,
            ..
        } = &mut self
        {
            *low_speech_probability = true;
        }
        self
    }
}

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
        let terms = (!custom_vocabulary.is_empty()).then_some(custom_vocabulary);
        let (custom_vocabulary, personal_vocabulary) = match definition.kind {
            ParakeetModelKind::TdtV2 => (terms, None),
            ParakeetModelKind::TdtV3 | ParakeetModelKind::TdtUltra => (None, terms),
            _ => (None, None),
        };
        ParakeetCommand::Transcribe {
            audio_path: audio_path.to_string_lossy().to_string(),
            model_id: Some(definition.id.to_string()),
            model_version: Some(Self::model_version_for(definition).to_string()),
            language,
            translate_to_english: translate,
            low_speech_probability: false,
            clean_mode: None,
            custom_vocabulary,
            personal_vocabulary,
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
            ParakeetModelKind::CohereTranscribe2Full8bit => "cohere_2_8bit",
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

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn transcribe_uses_the_loaded_model_and_its_vocabulary_protocol() {
    for definition in crate::parakeet::models::AVAILABLE_MODELS.iter() {
        let command = ParakeetManager::transcribe_command(
            definition,
            std::path::Path::new("take.wav"),
            None,
            false,
            vec![crate::parakeet::messages::ParakeetVocabularyTerm {
                text: "TestTerm".into(),
                aliases: vec![],
            }],
        );
        let json = serde_json::to_value(&command).unwrap();
        assert_eq!(
            json.get("personal_vocabulary").is_some(),
            crate::parakeet::models::is_v3_family(definition.id)
        );
        assert_eq!(
            json.get("custom_vocabulary").is_some(),
            definition.id == "parakeet-tdt-0.6b-v2"
        );
        assert_eq!(json["type"], "transcribe");
        assert_eq!(json["low_speech_probability"], false);
        assert!(json.get("clean_mode").is_none());
        let speculative = serde_json::to_value(command.without_blank_recovery()).unwrap();
        assert_eq!(speculative["low_speech_probability"], true);
        assert_eq!(json["model_id"], definition.id);
        assert_eq!(
            json["model_version"],
            ParakeetManager::model_version_for(definition)
        );
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn clean_mode_requires_cohere_explicit_english_and_enabled_dictation_fillers() {
    for definition in crate::parakeet::models::AVAILABLE_MODELS.iter() {
        for (language, take, fillers, clean) in [
            (Some("en"), Some(1), true, true),
            (Some("en"), Some(1), false, false),
            (Some("en"), None, true, false),
            (Some("ja"), Some(1), true, false),
            (Some("pl"), Some(1), true, false),
            (Some("ar"), Some(1), true, false),
            (Some("auto"), Some(1), true, false),
            (None, Some(1), true, false),
        ] {
            let command = ParakeetManager::transcribe_command(
                definition,
                Path::new("take.wav"),
                language.map(str::to_owned),
                false,
                vec![],
            )
            .with_cohere_mode(definition.kind, take, || fillers);
            let wire = serde_json::to_value(command).unwrap();
            assert_eq!(
                wire.get("clean_mode").map(|v| v.as_bool().unwrap()),
                (definition.id.starts_with("cohere-") && clean).then_some(true),
                "{} {language:?} {take:?} {fillers}",
                definition.id
            );
        }
    }
}
