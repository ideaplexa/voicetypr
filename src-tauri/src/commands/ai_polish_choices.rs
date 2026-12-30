//! The Polish choices that outlive a toggle: style, final language and each
//! provider's model.

use super::*;

pub(super) fn remember_model_only<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    provider: &str,
    model: &str,
) {
    let (current_provider, current_model) = stored_selection(store);
    let mut models = load_models_by_provider(store, &current_provider, &current_model);
    remember_provider_model(&mut models, provider, model);
    store.set("ai_models_by_provider", json!(models));
}

pub(super) fn saved_style<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Option<crate::ai::prompts::EnhancementPreset> {
    let options = store.get("enhancement_options")?;
    let preset = crate::ai::prompts::migrate_preset_str(options.get("preset")?.as_str()?, true);
    preset.requires_ai_formatting().then_some(preset)
}

/// Stages the global style and language for a provider change. They are the
/// user's choices: while Polish is off nothing applies them, so they stay saved
/// for when it is turned back on. Only removing the provider clears them.
pub(super) fn stage_polish_choices<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: bool,
    provider: &str,
) -> Result<(), String> {
    if enabled {
        let options = crate::ai::starting_style::take_enabled_options(store);
        store.set("enhancement_options", options_value(&options)?);
    } else if provider.is_empty() {
        store.set(
            "enhancement_options",
            options_value(&EnhancementOptions::default_for_ai_enabled(false))?,
        );
        store.set(
            "final_text_language",
            json!(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT),
        );
        store.set("transcription_task", json!(TRANSCRIPTION_TASK_TRANSCRIBE));
    }
    Ok(())
}

pub(super) fn options_value(options: &EnhancementOptions) -> Result<serde_json::Value, String> {
    serde_json::to_value(options)
        .map_err(|e| format!("Failed to serialize enhancement options: {}", e))
}

/// With an own provider, "off" is `ai_enabled`; writing the off preset over the
/// style as well (the tray's Off does) would only lose the user's choice.
pub(super) fn off_is_already_saved<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    options: &EnhancementOptions,
    own_provider_ready: bool,
) -> bool {
    let ai_enabled = store
        .get("ai_enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    own_provider_ready && !ai_enabled && !options.preset.requires_ai_formatting()
}
