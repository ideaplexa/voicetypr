use crate::commands::remote::{resolve_shareable_model_config, save_remote_settings};
use crate::remote::lifecycle::RemoteServerManager;
use crate::remote::settings::RemoteSettings;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tauri::async_runtime::Mutex as AsyncMutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

#[path = "settings_schema.rs"]
mod settings_schema;
#[cfg(test)]
pub(crate) use settings_schema::read_openai_realtime_streaming;
#[allow(unused_imports)]
pub use settings_schema::{
    get_supported_languages, normalize_final_text_language, normalize_speech_language_for_model,
    normalize_spoken_languages, normalize_stored_transcription_acceleration,
    normalize_transcription_mode, normalize_transcription_task,
    resolve_transcription_complete_sound, task_uses_translate_to_english,
    transcription_task_from_legacy, LanguageInfo, Settings, DEFAULT_INDICATOR_OFFSET,
    DEFAULT_WHISPER_SPEED_MODE, FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT, MAX_INDICATOR_OFFSET,
    MIN_INDICATOR_OFFSET, SETTINGS_NOT_SAVED, TRANSCRIPTION_MODE_LIVE_PREVIEW,
    TRANSCRIPTION_MODE_REGULAR, TRANSCRIPTION_TASK_TRANSCRIBE,
    TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH,
};
#[allow(unused_imports)]
pub(crate) use settings_schema::{
    migrate_whisper_speed_mode_default_on, normalize_island_start_details,
    read_gemini_native_cleanup, read_transcript_paragraphs, read_transcript_remove_fillers,
    read_whisper_speed_mode, resolve_pill_indicator_mode, transcript_remove_fillers,
    GEMINI_LIVE_STREAMING_KEY, OPENAI_REALTIME_STREAMING_KEY,
    WHISPER_SPEED_MODE_DEFAULT_ON_MIGRATED,
};
use settings_schema::{
    normalize_settings_mode, resolve_pill_indicator_style, update_channel_to_persist,
};

#[path = "settings_system.rs"]
mod settings_system;
#[cfg(test)]
use settings_system::save_pill_indicator_mode;
#[allow(unused_imports)]
pub use settings_system::{
    current_tray_menu_generation, get_autostart_status, get_transcription_acceleration_status,
    next_tray_menu_generation, set_audio_device, set_autostart, set_global_shortcut,
    set_model_from_tray, test_transcription_acceleration, update_tray_menu,
    update_tray_menu_with_generation,
};

#[path = "settings_store.rs"]
pub(crate) mod settings_store;
#[cfg(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_arch = "x86_64")
))]
pub(crate) use settings_store::load_own_nano_metal;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use settings_store::load_own_parakeet_v3;
pub(crate) use settings_store::load_parakeet_vocabulary_bias;
#[path = "settings_quick.rs"]
mod settings_quick;
pub(crate) use settings_quick::{save_quick_setting, QuickSetting};
#[path = "settings_patch.rs"]
pub(crate) mod settings_patch;
#[path = "settings_save.rs"]
mod settings_save;

#[path = "recording_settings.rs"]
mod recording_settings;
#[cfg(test)]
use recording_settings::recording_retention_days_from_legacy_count;
pub(crate) use recording_settings::{
    recording_retention_days_from_store, recording_retention_days_to_value,
};

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

// An off action invalidates even queued enables that already saw false.
static BUILTIN_POLISH_OFF_EPOCH: AtomicU64 = AtomicU64::new(0);
pub(crate) static SETTINGS_SAVE_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

struct PendingImmediatePolishOff {
    active: usize,
    original: Option<serde_json::Value>,
    commit_gen_at_begin: u64,
}

// Always acquired inside `trigger::policy::with_recording_keys_lock`.
static PENDING_IMMEDIATE_POLISH_OFF: LazyLock<StdMutex<HashMap<usize, PendingImmediatePolishOff>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

struct ImmediatePolishOffGuard<R: tauri::Runtime> {
    store: Arc<tauri_plugin_store::Store<R>>,
    active: bool,
}

impl<R: tauri::Runtime> ImmediatePolishOffGuard<R> {
    fn begin(store: &Arc<tauri_plugin_store::Store<R>>) -> (Self, Option<serde_json::Value>) {
        let key = Arc::as_ptr(store) as usize;
        let original = crate::trigger::policy::with_recording_keys_lock(|| {
            let mut pending = PENDING_IMMEDIATE_POLISH_OFF
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = pending
                .entry(key)
                .or_insert_with(|| PendingImmediatePolishOff {
                    active: 0,
                    original: store.get(crate::ai::builtin::SETTING_KEY),
                    commit_gen_at_begin: crate::trigger::policy::settings_commit_generation(),
                });
            entry.active += 1;
            let original = entry.original.clone();
            BUILTIN_POLISH_OFF_EPOCH.fetch_add(1, Ordering::AcqRel);
            store.set(crate::ai::builtin::SETTING_KEY, json!(false));
            original
        });
        (
            Self {
                store: Arc::clone(store),
                active: true,
            },
            original,
        )
    }

    fn commit(mut self) {
        self.active = false;
        let key = Arc::as_ptr(&self.store) as usize;
        crate::trigger::policy::with_recording_keys_lock(|| {
            let mut pending = PENDING_IMMEDIATE_POLISH_OFF
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = pending.get_mut(&key) {
                entry.active = entry.active.saturating_sub(1);
                if entry.active == 0 {
                    pending.remove(&key);
                } else {
                    entry.original = Some(json!(false));
                    entry.commit_gen_at_begin =
                        crate::trigger::policy::settings_commit_generation();
                }
            }
        });
    }
}

impl<R: tauri::Runtime> Drop for ImmediatePolishOffGuard<R> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let key = Arc::as_ptr(&self.store) as usize;
        crate::trigger::policy::with_recording_keys_lock(|| {
            let mut pending = PENDING_IMMEDIATE_POLISH_OFF
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(entry) = pending.get_mut(&key) else {
                return;
            };
            entry.active = entry.active.saturating_sub(1);
            if entry.active > 0 {
                return;
            }
            let Some(PendingImmediatePolishOff {
                original,
                commit_gen_at_begin,
                ..
            }) = pending.remove(&key)
            else {
                return;
            };
            if self.store.get(crate::ai::builtin::SETTING_KEY) != Some(json!(false)) {
                return;
            }
            match &original {
                Some(value) => self
                    .store
                    .set(crate::ai::builtin::SETTING_KEY, value.clone()),
                None => {
                    self.store.delete(crate::ai::builtin::SETTING_KEY);
                }
            }
            // If another save flushed the uncommitted `false` to disk while any
            // off action in this pending group waited, best-effort restore disk too.
            if original != Some(json!(false))
                && crate::trigger::policy::settings_commit_generation() != commit_gen_at_begin
            {
                let _ = self.store.save();
            }
        });
    }
}

/// The one way to write the writing settings while the app runs: `build` reads
/// what it merges with under the same lock as the write.
pub(crate) async fn save_writing_locked<R: tauri::Runtime>(
    app: &AppHandle<R>,
    build: impl FnOnce() -> Result<crate::writing::WritingSettings, String>,
) -> Result<crate::writing::WritingSettings, String> {
    let _guard = SETTINGS_SAVE_LOCK.lock().await;
    let writing = build()?;
    crate::writing::save_writing_settings(app, &writing)?;
    Ok(writing)
}

pub(crate) async fn persist_settings_and_invalidate<F, M>(
    app: &AppHandle,
    mutate: F,
    map_save_error: M,
) -> Result<(), String>
where
    F: FnOnce(&tauri_plugin_store::Store<tauri::Wry>) -> Result<(), String>,
    M: FnOnce(String) -> String,
{
    let guard = SETTINGS_SAVE_LOCK.lock().await;
    let store = app.store("settings").map_err(|e| e.to_string())?;
    mutate(&store)?;
    store.save().map_err(|e| map_save_error(e.to_string()))?;
    drop(store);
    drop(guard);

    crate::commands::audio::invalidate_recording_config_cache(app).await;
    crate::menu::runtime::refresh(app);
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[cfg(test)]
pub(crate) async fn persist_generic_settings<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Result<(), String> {
    // Native Polish maps are owned by ai::native_settings and the AISettings
    // payload, not Settings. Bulk settings saves must leave those keys intact.
    let _guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
        .lock()
        .await;
    stage_generic_migrations(store);
    if let Err(error) = store.save() {
        // Reload remains inside the same consent transaction.
        crate::trigger::policy::reload_settings_store(store);
        return Err(error.to_string());
    }
    crate::commands::ai_lifecycle::invalidate();
    Ok(())
}

/// Operations every generic save migrates. Callers use this before staging so
/// transaction-owned keys can be snapshotted exactly. Run under
/// `CONSENT_MUTATION_LOCK`.
pub(crate) fn generic_migration_changes<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> Vec<settings_patch::StoreChange> {
    // Consent belongs to its dedicated command. Generic saves migrate stored
    // choices rather than overwriting them from a potentially stale form.
    let consent = crate::telemetry::migrated_consent(Some(&json!({
        "telemetry_enabled":store.get("telemetry_enabled"),
        "analytics_enabled":store.get("analytics_enabled"),
        "crash_reporting_enabled":store.get("crash_reporting_enabled"),
    })));
    let mut changes = crate::telemetry::consent_value_changes(store, consent, false);
    changes.extend(crate::cloud_stt::superseded_model_changes(store));
    changes
}

/// Stages what every generic save migrates. Run under
/// `CONSENT_MUTATION_LOCK`.
#[cfg(test)]
pub(crate) fn stage_generic_migrations<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) {
    settings_patch::apply_store_changes(store, generic_migration_changes(store));
}

pub(crate) fn read_settings_snapshot(app: &AppHandle) -> Result<Settings, String> {
    let store = app.store("settings").map_err(|error| error.to_string())?;
    Ok(settings_store::snapshot(app, &store))
}

#[tauri::command]
pub async fn get_settings(app: AppHandle) -> Result<Settings, String> {
    let _guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
        .lock()
        .await;
    let store = app.store("settings").map_err(|e| e.to_string())?;
    recording_settings::load(&store);
    Ok(settings_store::snapshot(&app, &store))
}

async fn sync_running_sharing_server_to_model(
    app: &AppHandle,
    model_name: &str,
    engine: &str,
) -> Result<(), String> {
    let server_manager = app.state::<AsyncMutex<RemoteServerManager>>();
    let mut server = server_manager.lock().await;
    if !server.is_running() {
        return Ok(());
    }

    match resolve_shareable_model_config(app, model_name, engine).await {
        Ok((model_path, resolved_engine)) => {
            server.update_model(model_path, model_name.to_string(), resolved_engine);
            Ok(())
        }
        Err(err) => {
            log::warn!(
                "Stopping sharing because the selected model is no longer shareable: {}",
                err
            );
            server.stop().await;
            drop(server);

            let remote_state = app.state::<AsyncMutex<RemoteSettings>>();
            let mut remote_settings = remote_state.lock().await;
            remote_settings.server_config.enabled = false;
            save_remote_settings(app, &remote_settings)?;

            let _ = app.emit(
                "sharing-status-changed",
                json!({
                    "enabled": false,
                    "port": null,
                    "model_name": null
                }),
            );
            Ok(())
        }
    }
}

/// A model change decided from one selection: it is saved only if that
/// selection is still the current one, checked under the save lock.
pub(crate) struct GuardedModelChange {
    /// The engine and model the change was decided from.
    pub expected: (String, String),
    /// The dictation language it was decided for, when another one voids it.
    pub language: Option<String>,
    /// The switch to remember for Undo once the model is stored; None forgets the last one.
    pub remember: Option<crate::commands::engine_switch::EngineSwitch>,
    pub(crate) language_choice: Option<crate::commands::engine_switch::ChoiceGuard>,
}

impl GuardedModelChange {
    /// Whether the selection and language it was decided from are still the stored ones.
    pub(crate) fn holds(&self, selected: &(String, String), language: &str) -> bool {
        *selected == self.expected && self.language.as_deref().is_none_or(|l| l == language)
    }

    /// Only the model, its engine and the language come from the change; the rest
    /// is what is stored now, so a snapshot read before the decision puts nothing back.
    /// Built-in Polish is left alone: an opt-out saved meanwhile is never undone.
    pub(crate) fn applied(&self, decided: Settings, stored: Settings) -> Settings {
        Settings {
            current_model: decided.current_model,
            current_model_engine: decided.current_model_engine,
            speech_language: decided.speech_language,
            builtin_polish_enabled: None,
            ..stored
        }
    }
}

#[tauri::command]
pub async fn save_settings(
    app: AppHandle,
    settings: Settings,
    update_channel_explicit: Option<bool>,
    changed_keys: Option<Vec<String>>,
) -> Result<(), String> {
    save_settings_with(
        app,
        settings,
        update_channel_explicit,
        changed_keys,
        None,
        false,
    )
    .await
    .map(|_| ())
}

/// Profile Replace imports own the complete portable recording-key state,
/// including an intentionally absent separate push-to-talk key. Ordinary whole-object
/// compatibility saves still preserve an absent optional key as before.
pub(crate) async fn save_settings_for_profile_import(
    app: AppHandle,
    settings: Settings,
    update_channel_explicit: Option<bool>,
    changed_keys: Option<Vec<String>>,
) -> Result<(), String> {
    save_settings_with(
        app,
        settings,
        update_channel_explicit,
        changed_keys,
        None,
        true,
    )
    .await
    .map(|_| ())
}

/// Saves `settings` only while the selection is still `change.expected` and no
/// remote source is active. `Ok(false)`: the user chose something else meanwhile,
/// nothing was saved.
pub(crate) async fn save_settings_guarded(
    app: AppHandle,
    settings: Settings,
    change: GuardedModelChange,
) -> Result<bool, String> {
    save_settings_with(app, settings, None, None, Some(change), false).await
}

pub(crate) async fn when_local_selection_is(
    app: &AppHandle,
    expected: &Settings,
    work: impl FnOnce() -> bool,
) -> Result<bool, String> {
    let _save_guard = SETTINGS_SAVE_LOCK.lock().await;
    let current = get_settings(app.clone()).await?;
    if current.current_model != expected.current_model
        || current.current_model_engine != expected.current_model_engine
        || current.speech_language != expected.speech_language
        || crate::commands::speech_language::is_remote(app).await
    {
        return Ok(false);
    }
    Ok(work())
}

async fn save_settings_with<R: super::recording_runtime::RecordingRuntime>(
    app: AppHandle<R>,
    settings: Settings,
    update_channel_explicit: Option<bool>,
    changed_keys: Option<Vec<String>>,
    guarded: Option<GuardedModelChange>,
    exact_recording_keys: bool,
) -> Result<bool, String> {
    settings_save::save_settings_with_impl(
        app,
        settings,
        update_channel_explicit,
        changed_keys,
        guarded,
        exact_recording_keys,
    )
    .await
}

/// The recording keys after a settings save that changed `changed` (settings
/// field names): each recording key the action did not change stays as saved.
pub(crate) fn recording_keys_changed_by(
    settings: &Settings,
    changed: &[String],
    saved: &crate::trigger::policy::RecordingKeys,
) -> crate::trigger::policy::RecordingKeys {
    let changed = |key: &str| changed.iter().any(|name| name == key);
    crate::trigger::policy::RecordingKeys {
        hotkey: if changed("hotkey") {
            settings.hotkey.clone()
        } else {
            saved.hotkey.clone()
        },
        recording_mode: if changed("recording_mode") {
            settings.recording_mode.clone()
        } else {
            saved.recording_mode.clone()
        },
        use_different_ptt_key: if changed("use_different_ptt_key") {
            settings.use_different_ptt_key
        } else {
            saved.use_different_ptt_key
        },
        ptt_hotkey: if changed("ptt_hotkey") {
            settings
                .ptt_hotkey
                .clone()
                .or_else(|| saved.ptt_hotkey.clone())
        } else {
            saved.ptt_hotkey.clone()
        },
        ..saved.clone()
    }
}
