use super::super::{settings_store, Settings, SETTINGS_NOT_SAVED, SETTINGS_SAVE_LOCK};
use super::patch::{PatchWriteContext, SettingsPatch};
use crate::commands::recording_runtime::RecordingRuntime;
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::StoreExt;

/// Applies a quick patch atomically and then follows the established settings
/// write sequence. The callback runs only for the native app, after the durable
/// write and before the menu refresh, so language/model undo bookkeeping can
/// still be ordered ahead of the refresh.
pub(crate) async fn apply_settings_patch<R, F>(
    app: &AppHandle<R>,
    patch: SettingsPatch,
    after_commit: F,
) -> Result<(), String>
where
    R: RecordingRuntime,
    F: FnOnce(&AppHandle, &Settings, &Settings),
{
    let _guard = SETTINGS_SAVE_LOCK.lock().await;
    let store = app.store("settings").map_err(|_| SETTINGS_NOT_SAVED)?;
    let previous_language = store
        .get("speech_language")
        .or_else(|| store.get("language"))
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| Settings::default().speech_language);
    let before = Settings {
        current_model_engine: store
            .get("current_model_engine")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "whisper".into()),
        speech_language: previous_language.clone(),
        spoken_languages: settings_store::spoken_languages(&store, &previous_language),
        selected_microphone: store
            .get("selected_microphone")
            .and_then(|value| value.as_str().map(str::to_owned)),
        ..Settings::default()
    };
    let mut after = before.clone();
    patch.apply_to(&mut after);
    let changes = patch.store_changes(&store, &after, &PatchWriteContext::quick());
    crate::trigger::policy::with_recording_keys_lock(|| store.save_changes(changes))
        .map_err(|_| SETTINGS_NOT_SAVED)?;

    crate::commands::audio::invalidate_recording_config_cache(app).await;
    if let Some(native) = R::native(app) {
        after_commit(native, &before, &after);
        crate::menu::runtime::refresh(native);
    }
    let _ = app.emit("settings-changed", ());
    Ok(())
}
