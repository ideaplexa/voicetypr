//! Only normalized enums, catalog IDs, booleans and counts cross this boundary.
//! Never serialize Settings, WritingSettings or the raw store, even for JSON.
use super::OutputArgs;
use crate::ai::{catalog, prompts};
use crate::cloud_stt::CloudProvider;
use crate::commands::settings::{settings_store, Settings, TRANSCRIPTION_MODE_LIVE_PREVIEW};
use crate::provider_capabilities::ProviderEngine;
use crate::whisper::manager::WhisperManager;
use serde_json::{json, Value};
use tauri::{async_runtime::RwLock, AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;

pub(super) struct Selection {
    pub engine: Option<ProviderEngine>,
    pub model: Option<String>,
    pub ai_provider: Option<String>,
    pub ai_model: Option<&'static str>,
}

impl Selection {
    pub async fn read<R: Runtime>(app: &AppHandle<R>, s: &Settings) -> Result<Self, String> {
        let engine = ProviderEngine::from_engine_str(&s.current_model_engine);
        let model = match engine {
            Some(ProviderEngine::TinyAsr) => Some("tinyasr".into()),
            Some(ProviderEngine::Whisper) => app
                .state::<RwLock<WhisperManager>>()
                .read()
                .await
                .get_models_status()
                .remove(&s.current_model)
                .map(|m| m.name),
            Some(ProviderEngine::Parakeet) => crate::parakeet::models::catalog_for_platform(
                std::env::consts::OS,
                std::env::consts::ARCH,
            )
            .into_iter()
            .find(|m| m.id == s.current_model)
            .map(|m| m.id.to_owned()),
            Some(e) => {
                CloudProvider::from_id(e.as_str()).map(|p| p.selected_model(app).id.to_owned())
            }
            None => None,
        };
        let store = app.store("settings").map_err(|_| "Settings unavailable")?;
        let ai_provider = store.get("ai_provider").and_then(|v| {
            let id = v.as_str()?;
            catalog::runtime_kind(id).map(|_| id.to_owned())
        });
        let ai_model = store.get("ai_model").and_then(|v| {
            catalog::find_model(ai_provider.as_deref()?, v.as_str()?).map(|m| m.model_id.as_str())
        });
        Ok(Self {
            engine,
            model,
            ai_provider,
            ai_model,
        })
    }
}

pub(super) async fn snapshot<R: Runtime>(app: &AppHandle<R>) -> Result<Value, String> {
    let store = app.store("settings").map_err(|_| "Settings unavailable")?;
    let s = settings_store::snapshot(app, &store);
    let selected = Selection::read(app, &s).await?;
    let w = crate::writing::load_writing_settings(app)?;
    let ai_enabled = store
        .get("ai_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Report the saved preset, before per-app overrides or runtime fallback.
    let preset = match store.get("enhancement_options") {
        Some(value) => prompts::parse_enhancement_options_from_value(&value, ai_enabled)?,
        None => prompts::EnhancementOptions::default_for_ai_enabled(ai_enabled),
    }
    .preset;
    let mode = match s.recording_mode.as_str() {
        "toggle" | "push_to_talk" | "hybrid" => Some(s.recording_mode.as_str()),
        _ => None,
    };
    Ok(json!({
        "schema_version": 1,
        "version": env!("CARGO_PKG_VERSION"),
        "settings": {
            "current_model_engine": selected.engine.map(ProviderEngine::as_str),
            "current_model": selected.model,
            "speech_language": s.speech_language,
            "spoken_languages": s.spoken_languages,
            "transcription_task": s.transcription_task,
            "final_text_language": s.final_text_language,
            "transcription_mode": s.transcription_mode,
            "live_preview": s.transcription_mode == TRANSCRIPTION_MODE_LIVE_PREVIEW,
            "openai_realtime_streaming": s.openai_realtime_streaming,
            "gemini_live_streaming": s.gemini_live_streaming,
            "gemini_native_cleanup": s.gemini_native_cleanup,
            "transcript_paragraphs": s.transcript_paragraphs,
            "transcript_remove_fillers": s.transcript_remove_fillers,
            "whisper_speed_mode": s.whisper_speed_mode,
            "recording_mode": mode,
            "use_different_ptt_key": s.use_different_ptt_key,
            "ai_enabled": ai_enabled,
            "ai_provider": selected.ai_provider,
            "ai_model": selected.ai_model,
            "enhancement_preset": preset,
            "local_light_enabled": s.labs_local_polish_enabled.unwrap_or(false),
            "polish_keep_words": s.polish_keep_words,
            "polish_context_enabled": s.polish_context_enabled,
            "learned_tone_enabled": s.learned_tone_enabled,
            "parakeet_vocabulary_bias": s.labs_parakeet_vocabulary_bias,
            "spoken_punctuation": w.spoken_punctuation,
            "editing_commands": w.editing_commands,
            "agent_note_enabled": w.agent_note.enabled,
            "enabled_custom_words": w.custom_words.iter().filter(|r| r.enabled).count(),
            "enabled_dictionary_packs": w.enabled_dictionary_packs.len(),
            "enabled_replacements": w.replacements.iter().filter(|r| r.enabled).count(),
            "enabled_snippets": w.snippets.iter().filter(|r| r.enabled).count(),
            "enabled_app_rules": w.app_formatting_rules.iter().filter(|r| r.enabled).count(),
        }
    }))
}

pub(super) async fn run(
    app: &AppHandle,
    args: OutputArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = snapshot(app).await?;
    println!("{}", render(&report, args.json)?);
    Ok(())
}

pub(super) fn render(report: &Value, json: bool) -> Result<String, Box<dyn std::error::Error>> {
    use std::fmt::Write;
    if json {
        return Ok(serde_json::to_string_pretty(report)?);
    }
    let mut output = String::new();
    if let Some(fields) = report["settings"].as_object() {
        for (key, value) in fields {
            let label = key.replace('_', " ");
            let display = match value {
                Value::Null => "unset or private".to_owned(),
                Value::String(s) => s.clone(),
                Value::Array(values) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => value.to_string(),
            };
            writeln!(output, "{label:30} {display}")?;
        }
    }
    Ok(output.trim_end().to_owned())
}
