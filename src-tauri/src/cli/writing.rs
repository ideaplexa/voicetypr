use std::error::Error;

use serde_json::json;

use crate::commands::audio::CliTranscriptionOptions;

fn valid_dictionary_pack_id_list() -> String {
    transcript_text::packs::dictionary_pack_metadata()
        .into_iter()
        .map(|pack| pack.id)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn parse_cli_dictionary_pack_id(value: &str) -> Result<String, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if let Some(id) = transcript_text::packs::sanitize_dictionary_pack_ids(&[normalized]).first() {
        return Ok(id.clone());
    }
    Err(format!(
        "unknown dictionary pack '{value}'. Valid pack IDs: {}",
        valid_dictionary_pack_id_list()
    ))
}

pub(super) fn merge_cli_writing_settings(
    base: &crate::writing::WritingSettings,
    cli_packs: &[String],
) -> crate::writing::WritingSettings {
    let mut merged = base.clone();
    let mut pack_ids = base.enabled_dictionary_packs.clone();
    pack_ids.extend(cli_packs.iter().cloned());
    merged.enabled_dictionary_packs =
        transcript_text::packs::sanitize_dictionary_pack_ids(&pack_ids);
    merged
}

#[derive(Debug, Clone)]
pub(super) struct CliWritingContext {
    pub(super) settings: crate::writing::WritingSettings,
    pub(super) apply_writing: bool,
    pub(super) force_ai_off: bool,
}

impl CliWritingContext {
    pub(super) fn transcription_options(&self) -> CliTranscriptionOptions {
        CliTranscriptionOptions {
            writing_settings: Some(self.settings.clone()),
            apply_writing: self.apply_writing,
            force_ai_off: self.force_ai_off,
            engine_vocabulary: true,
        }
    }

    pub(super) fn pipeline_overrides(&self) -> crate::writing::WritingPipelineOverrides {
        crate::writing::WritingPipelineOverrides {
            settings: Some(self.settings.clone()),
            force_ai_off: self.force_ai_off,
        }
    }
}

fn cli_writing_flags_active(apply_writing: bool, packs: &[String]) -> bool {
    apply_writing || !packs.is_empty()
}

pub(super) async fn load_cli_writing_context(
    app: &tauri::AppHandle,
    apply_writing: bool,
    no_polish: bool,
    packs: &[String],
    app_name: Option<String>,
) -> Result<Option<CliWritingContext>, Box<dyn Error>> {
    if !cli_writing_flags_active(apply_writing, packs) && app_name.is_none() {
        return Ok(None);
    }
    let mut base =
        crate::writing::vocabulary_scope::load(app, None).map_err(std::io::Error::other)?;
    base.vocabulary.context.app_name = app_name;
    Ok(Some(CliWritingContext {
        settings: merge_cli_writing_settings(&base, packs),
        apply_writing,
        force_ai_off: no_polish,
    }))
}

pub(super) fn add_cli_writing_payload_fields(
    payload: &mut serde_json::Value,
    context: Option<&CliWritingContext>,
    writing_applied: bool,
) {
    let Some(context) = context else {
        return;
    };
    payload["writing_applied"] = json!(writing_applied);
    payload["dictionary_packs"] = json!(context.settings.enabled_dictionary_packs.as_slice());
}
