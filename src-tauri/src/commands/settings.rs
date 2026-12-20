use crate::audio::device_watcher::try_start_device_watcher_if_ready;
use crate::commands::first_week::FirstWeekProgress;
use crate::commands::remote::{resolve_shareable_model_config, save_remote_settings};
use crate::commands::shortcuts;
use crate::commands::updater::{UpdateChannel, UPDATE_CHANNEL_EXPLICIT_KEY};
use crate::parakeet::ParakeetManager;
use crate::remote::lifecycle::RemoteServerManager;
use crate::remote::settings::RemoteSettings;
use crate::whisper::languages::{validate_language, SUPPORTED_LANGUAGES};
use crate::whisper::manager::WhisperManager;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tauri::async_runtime::Mutex as AsyncMutex;

/// Generation counter for tray menu updates to prevent race conditions.
/// Each update increments this and checks if it's still current before applying.
static TRAY_MENU_GENERATION: AtomicU64 = AtomicU64::new(0);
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
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

// Recording indicator offset constants (in pixels)
pub const MIN_INDICATOR_OFFSET: u32 = 10;
pub const MAX_INDICATOR_OFFSET: u32 = 50;
pub const DEFAULT_INDICATOR_OFFSET: u32 = 10;

pub const TRANSCRIPTION_TASK_TRANSCRIBE: &str = "transcribe";
pub const TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH: &str = "translate_to_english";
pub const FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT: &str = "same_as_transcript";
pub const TRANSCRIPTION_MODE_REGULAR: &str = "regular";
pub const TRANSCRIPTION_MODE_LIVE_PREVIEW: &str = "live_preview";
pub const DEFAULT_WHISPER_SPEED_MODE: bool =
    cfg!(all(target_os = "macos", target_arch = "aarch64"));

pub(crate) async fn persist_settings_and_invalidate<F, M>(
    app: &AppHandle,
    mutate: F,
    map_save_error: M,
) -> Result<(), String>
where
    F: FnOnce(&tauri_plugin_store::Store<tauri::Wry>) -> Result<(), String>,
    M: FnOnce(String) -> String,
{
    let store = app.store("settings").map_err(|e| e.to_string())?;
    mutate(&store)?;
    store.save().map_err(|e| map_save_error(e.to_string()))?;
    drop(store);

    crate::commands::audio::invalidate_recording_config_cache(app).await;
    crate::menu::runtime::refresh(app);
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[path = "settings_store.rs"]
pub(crate) mod settings_store;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use settings_store::load_own_nano_metal;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use settings_store::{load_own_parakeet_v3, load_parakeet_vocabulary_bias};
#[path = "settings_quick.rs"]
mod settings_quick;
pub(crate) use settings_quick::{save_quick_setting, QuickSetting};
#[path = "settings_patch.rs"]
pub(crate) mod settings_patch;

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

/// The reason a settings save that could not be written gives the user.
pub const SETTINGS_NOT_SAVED: &str =
    "Voicetypr couldn't save your settings to disk, so nothing changed.";

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub hotkey: String,
    pub current_model: String,
    pub current_model_engine: String,
    pub speech_language: String,
    /// Every language the user speaks, `speech_language` included. The router
    /// keeps a model that covers them all when it switches engine.
    #[serde(default)]
    pub spoken_languages: Vec<String>,
    pub transcription_task: String,
    pub final_text_language: String,
    pub theme: String,
    #[serde(default)]
    pub polish_keep_words: bool,
    #[serde(default)]
    pub learned_tone_enabled: bool,
    #[serde(default = "default_true")]
    pub polish_context_enabled: bool,
    /// Legacy IPC and storage only. Hosted Polish is unavailable.
    #[serde(default)]
    pub builtin_polish_enabled: Option<bool>,
    #[serde(default)]
    pub labs_local_polish_enabled: Option<bool>,
    /// Manual store opt-in. Generic saves do not write this key.
    #[serde(default)]
    pub labs_own_parakeet_v3: bool,
    /// Manual store opt-in. Generic saves do not write this key.
    #[serde(default)]
    pub labs_own_nano_metal: bool,
    /// Manual store opt-in for vocabulary biasing in the own Parakeet runtime;
    /// effective only with `labs_own_parakeet_v3`. Generic saves do not write it.
    #[serde(default)]
    pub labs_parakeet_vocabulary_bias: bool,
    // Settings disclosure mode. Post-cutover this is always "recommended".
    #[serde(default = "default_settings_mode")]
    pub settings_mode: String,
    pub transcription_cleanup_days: Option<u32>,
    pub pill_position: Option<(f64, f64)>,
    pub launch_at_startup: bool,
    pub onboarding_completed: bool,
    pub check_updates_automatically: bool,
    pub selected_microphone: Option<String>,
    /// Polish style picked in onboarding; applied when Polish first turns on.
    #[serde(default)]
    pub starting_polish_style: Option<String>,
    // Push-to-talk support
    pub recording_mode: String, // "toggle" or "push_to_talk"
    pub use_different_ptt_key: bool,
    pub ptt_hotkey: Option<String>,
    pub keep_transcription_in_clipboard: bool,
    // Audio feedback
    #[serde(default = "default_true")]
    pub play_sound_on_recording: bool,
    #[serde(default = "default_true")]
    pub play_sound_on_transcription_complete: bool,
    #[serde(default = "default_true")]
    pub play_sound_on_paste_success: bool,
    // Pill indicator visibility mode: "never", "always", or "when_recording"
    pub pill_indicator_mode: String,
    // Pill indicator detail level: "compact" or "full"
    #[serde(default = "default_pill_indicator_style")]
    pub pill_indicator_style: String,
    #[serde(default = "default_island_start_details")]
    pub island_start_details: String,
    // Island shows words as they arrive while streaming is on (default on).
    #[serde(default = "default_true")]
    pub island_live_words: bool,
    #[serde(default = "default_telemetry_enabled")]
    pub telemetry_enabled: bool,
    // Pill indicator screen position
    pub pill_indicator_position: String,
    // Pill indicator offset from screen edge in pixels (10-50)
    pub pill_indicator_offset: u32,
    // Pause system media during recording
    pub pause_media_during_recording: bool,
    /// Lets `voicetypr dictate` start and stop a dictation. Off by default: any
    /// program running as the user could otherwise open the microphone.
    #[serde(default)]
    pub allow_cli_dictation: bool,
    /// Lets local agents retranscribe a saved recording. Desktop opt-in only.
    #[serde(default)]
    pub allow_agent_audio_access: bool,
    /// Opt-in active Auto-Router v2 mismatch retry. Off means shadow-only.
    #[serde(default)]
    pub auto_router_v2_reroute_enabled: bool,
    // Automatically paste transcription text into the active window
    pub auto_paste_transcription: bool,
    // Network sharing settings
    pub sharing_port: Option<u16>,
    pub sharing_password: Option<String>,
    // Recording persistence settings
    pub save_recordings: bool,
    #[serde(default = "recording_settings::default_save_failed")]
    pub save_failed_recordings: bool,
    pub recording_retention_days: Option<u32>, // None = keep forever
    // Transcription hardware acceleration: "auto" | "gpu" | "cpu"
    #[serde(default = "default_transcription_acceleration")]
    pub transcription_acceleration: String,
    // Whisper context-load speed optimization. Only applied on Apple-Silicon Metal.
    #[serde(default = "default_whisper_speed_mode")]
    pub whisper_speed_mode: bool,
    // Product-facing streaming preview mode: "regular" | "live_preview"
    #[serde(default = "default_transcription_mode")]
    pub transcription_mode: String,
    // Shared local formatting stage: paragraph breaks on long takes (pause-based).
    #[serde(default = "default_true")]
    pub transcript_paragraphs: bool,
    // Shared local formatting stage: drop English fillers (um, uh) and obvious stutters.
    #[serde(default = "default_true")]
    pub transcript_remove_fillers: bool,
    // Direct-install updater channel: "stable" | "beta"
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    #[serde(default)]
    pub first_week: FirstWeekProgress,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: shortcuts::FALLBACK_PRIMARY.to_string(),
            current_model: "".to_string(), // Empty means auto-select
            current_model_engine: "whisper".to_string(),
            speech_language: "en".to_string(),
            spoken_languages: Vec::new(),
            transcription_task: TRANSCRIPTION_TASK_TRANSCRIBE.to_string(),
            final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string(),
            theme: "system".to_string(),
            polish_keep_words: false,
            learned_tone_enabled: false,
            polish_context_enabled: true,
            builtin_polish_enabled: None,
            labs_local_polish_enabled: None,
            labs_own_parakeet_v3: false,
            labs_own_nano_metal: false,
            labs_parakeet_vocabulary_bias: false,
            settings_mode: default_settings_mode(),
            transcription_cleanup_days: None, // None means keep forever
            pill_position: None,              // No saved position initially
            launch_at_startup: false,         // Default to not launching at startup
            onboarding_completed: false,      // Default to not completed
            check_updates_automatically: true, // Default to automatic update checks; installs still require confirmation
            selected_microphone: None,         // Default to system default microphone
            starting_polish_style: None,
            recording_mode: "toggle".to_string(), // Default to toggle mode for backward compatibility
            use_different_ptt_key: false,         // Default to using same key
            ptt_hotkey: None,                     // Empty until the user picks a separate hold key
            keep_transcription_in_clipboard: false, // Default to restoring clipboard after paste
            play_sound_on_recording: true,
            play_sound_on_transcription_complete: true,
            play_sound_on_paste_success: true,
            pill_indicator_mode: "always".to_string(), // New installs keep the resting dot visible
            pill_indicator_style: default_pill_indicator_style(),
            island_start_details: default_island_start_details(),
            island_live_words: true,
            telemetry_enabled: true,
            pill_indicator_position: "bottom-center".to_string(), // Default to bottom center of screen
            pill_indicator_offset: DEFAULT_INDICATOR_OFFSET,
            pause_media_during_recording: false, // Default to off; user opts in
            allow_cli_dictation: false,
            allow_agent_audio_access: false,
            auto_router_v2_reroute_enabled: false,
            auto_paste_transcription: true, // Default to auto-pasting transcription
            sharing_port: Some(47842),      // Default network sharing port
            sharing_password: None,         // No password by default
            save_recordings: false,         // Successful takes are not kept by default
            save_failed_recordings: true,
            recording_retention_days: Some(30), // Default cleanup period when saving is enabled
            transcription_acceleration: "auto".to_string(),
            whisper_speed_mode: DEFAULT_WHISPER_SPEED_MODE,
            transcription_mode: TRANSCRIPTION_MODE_REGULAR.to_string(),
            transcript_paragraphs: true,
            transcript_remove_fillers: true,
            update_channel: default_update_channel(),
            first_week: FirstWeekProgress::default(),
        }
    }
}

fn default_telemetry_enabled() -> bool {
    true
}
fn default_island_start_details() -> String {
    "changed".into()
}
pub(crate) fn normalize_island_start_details(value: &str) -> &str {
    match value {
        "always" | "never" => value,
        _ => "changed",
    }
}

fn default_pill_indicator_style() -> String {
    "compact".to_string()
}

fn default_settings_mode() -> String {
    "recommended".to_string()
}

fn normalize_settings_mode(value: Option<&str>) -> String {
    // Legacy adopter contract: pre-cutover stores may carry "advanced"; normalize it to "recommended".
    match value {
        Some("advanced") | Some("recommended") | None => default_settings_mode(),
        Some(_) => default_settings_mode(),
    }
}

fn resolve_pill_indicator_style(stored: Option<String>) -> String {
    match stored.as_deref() {
        Some("compact" | "full") => stored.unwrap_or_default(),
        _ => default_pill_indicator_style(),
    }
}

fn default_update_channel() -> String {
    UpdateChannel::from_stored(None).as_str().to_string()
}

fn update_channel_to_persist(
    stored_channel: Option<&str>,
    stored_explicit: bool,
    selected_now: bool,
    requested: UpdateChannel,
) -> Option<UpdateChannel> {
    if stored_explicit || selected_now || stored_channel == Some("beta") {
        Some(requested)
    } else {
        None
    }
}

fn default_transcription_acceleration() -> String {
    "auto".to_string()
}

fn default_whisper_speed_mode() -> bool {
    DEFAULT_WHISPER_SPEED_MODE
}

pub(crate) const WHISPER_SPEED_MODE_DEFAULT_ON_MIGRATED: &str =
    "whisper_speed_mode_default_on_migrated";

/// One-time switch of existing installs to the speed-mode default. Returns
/// whether the store changed; later user choices are never overridden.
pub(crate) fn migrate_whisper_speed_mode_default_on<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    platform_default: bool,
) -> bool {
    if !platform_default || store.get(WHISPER_SPEED_MODE_DEFAULT_ON_MIGRATED).is_some() {
        return false;
    }
    store.set("whisper_speed_mode", json!(true));
    store.set(WHISPER_SPEED_MODE_DEFAULT_ON_MIGRATED, json!(true));
    true
}

fn default_transcription_mode() -> String {
    TRANSCRIPTION_MODE_REGULAR.to_string()
}

/// Defaults to on when never saved (old stores).
pub(crate) fn read_transcript_paragraphs(app: &AppHandle) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get("transcript_paragraphs"))
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

pub(crate) fn read_transcript_remove_fillers(app: &AppHandle) -> bool {
    app.store("settings")
        .map(|store| transcript_remove_fillers(&store))
        .unwrap_or(true)
}

/// On when never saved; a saved value, including false, is kept.
pub(crate) fn transcript_remove_fillers<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> bool {
    store
        .get("transcript_remove_fillers")
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

pub(crate) fn read_whisper_speed_mode<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get("whisper_speed_mode"))
        .and_then(|value| value.as_bool())
        .unwrap_or(DEFAULT_WHISPER_SPEED_MODE)
}

pub fn normalize_transcription_mode(value: Option<&str>) -> String {
    match value {
        Some(TRANSCRIPTION_MODE_LIVE_PREVIEW) => TRANSCRIPTION_MODE_LIVE_PREVIEW.to_string(),
        _ => TRANSCRIPTION_MODE_REGULAR.to_string(),
    }
}

fn default_true() -> bool {
    true
}

pub fn resolve_transcription_complete_sound(
    stored: Option<bool>,
    legacy_recording_end: Option<bool>,
) -> bool {
    stored.or(legacy_recording_end).unwrap_or(true)
}

pub fn normalize_stored_transcription_acceleration(value: Option<&str>) -> String {
    match value {
        Some("gpu") => "gpu".to_string(),
        Some("cpu") => "cpu".to_string(),
        _ => "auto".to_string(),
    }
}

pub fn transcription_task_from_legacy(translate_to_english: bool) -> String {
    if translate_to_english {
        TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH.to_string()
    } else {
        TRANSCRIPTION_TASK_TRANSCRIBE.to_string()
    }
}

pub fn normalize_transcription_task(
    task: Option<&str>,
    legacy_translate_to_english: bool,
) -> String {
    match task {
        Some(TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH) => {
            TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH.to_string()
        }
        Some(TRANSCRIPTION_TASK_TRANSCRIBE) => TRANSCRIPTION_TASK_TRANSCRIBE.to_string(),
        _ => transcription_task_from_legacy(legacy_translate_to_english),
    }
}

pub fn task_uses_translate_to_english(task: &str) -> bool {
    task == TRANSCRIPTION_TASK_TRANSLATE_TO_ENGLISH
}

pub fn normalize_final_text_language(value: Option<&str>, transcription_task: &str) -> String {
    if task_uses_translate_to_english(transcription_task) {
        "en".to_string()
    } else {
        match value {
            Some(FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT) | None => {
                FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.to_string()
            }
            Some(value) => validate_language(Some(value)).to_string(),
        }
    }
}

pub(crate) fn resolve_pill_indicator_mode(
    stored_mode: Option<String>,
    legacy_show_pill: Option<bool>,
    default_mode: String,
) -> String {
    if let Some(mode) = stored_mode {
        return mode;
    }

    if let Some(show) = legacy_show_pill {
        if show {
            return "always".to_string();
        }
        return "when_recording".to_string();
    }

    default_mode
}

#[path = "recording_settings.rs"]
mod recording_settings;
#[cfg(test)]
use recording_settings::recording_retention_days_from_legacy_count;
pub(crate) use recording_settings::{
    recording_retention_days_from_store, recording_retention_days_to_value,
};

/// The language a source is asked for. Delegates to the one support table
/// (`menu::languages::resolve`); a source that picks the language itself is
/// still handed the choice, which it ignores.
pub fn normalize_speech_language_for_model(
    engine: &str,
    model_name: &str,
    speech_language: &str,
) -> String {
    crate::menu::languages::resolve(engine, model_name, None, speech_language)
        .used()
        .map(str::to_string)
        .unwrap_or_else(|| validate_language(Some(speech_language)).to_string())
}

/// Known codes only, each once: the dictation language first (choosing a
/// language to dictate means you speak it), then the others in the user's order.
pub fn normalize_spoken_languages(spoken: Vec<String>, speech_language: &str) -> Vec<String> {
    let speech_language = validate_language(Some(speech_language));
    let mut normalized: Vec<String> = Vec::new();
    for code in std::iter::once(speech_language.to_string()).chain(spoken) {
        if crate::whisper::languages::is_language_supported(&code) && !normalized.contains(&code) {
            normalized.push(code);
        }
    }
    normalized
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
    mut settings: Settings,
    update_channel_explicit: Option<bool>,
    changed_keys: Option<Vec<String>>,
    guarded: Option<GuardedModelChange>,
    exact_recording_keys: bool,
) -> Result<bool, String> {
    let polish_epoch = BUILTIN_POLISH_OFF_EPOCH.load(Ordering::Acquire);
    let mut patch = if guarded.is_some() {
        settings_patch::SettingsPatch::default()
    } else {
        settings_patch::SettingsPatch::from_settings(&settings, changed_keys.as_deref())
    };
    // Switching built-in Polish off takes effect before any other save or check
    // runs, so a dictation that ends meanwhile sends nothing. Only an action
    // that owns the Polish key may do this; an older snapshot containing false
    // is not an off write. Under the lock a save stages in, so it never lands
    // between that save's check and write below.
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let (immediate_polish_off, builtin_polish_at_start) =
        if patch.builtin_polish_enabled == Some(Some(false)) {
            let (guard, original) = ImmediatePolishOffGuard::begin(&store);
            (Some(guard), original)
        } else {
            (None, store.get(crate::ai::builtin::SETTING_KEY))
        };
    let _save_guard = SETTINGS_SAVE_LOCK.lock().await;
    // Rebind after `_save_guard` so any early error rolls back the pre-lock off
    // write while `SETTINGS_SAVE_LOCK` is still held.
    let mut immediate_polish_off = immediate_polish_off;
    // Only the action that changed the Polish switch writes it, so a save
    // made from an older copy never switches Polish back on.
    let polish_changed = changed_keys
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|key| key == "builtin_polish_enabled");
    // Partial saves start from what is stored now, not from unrelated fields in
    // the whole-object compatibility payload. Only the typed patch is overlaid.
    let fresh = {
        let _consent = crate::commands::telemetry::CONSENT_MUTATION_LOCK
            .lock()
            .await;
        settings_store::snapshot(&app, &store)
    };

    let stored_selection = || {
        let defaults = Settings::default();
        let stored = |key: &str, default: String| {
            store
                .get(key)
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or(default)
        };
        (
            stored("current_model_engine", defaults.current_model_engine),
            stored("current_model", defaults.current_model),
        )
    };
    // As get_settings reads it, so an unchanged legacy value is not a new language.
    let stored_speech_language = || {
        store
            .get("speech_language")
            .or_else(|| store.get("language"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| Settings::default().speech_language)
    };
    let mut remember = None;
    let mut guarded_selection = None;
    let mut language_choice = None;
    if let Some(change) = guarded {
        let current = stored_selection();
        if !change.holds(&current, &fresh.speech_language)
            || crate::commands::speech_language::is_remote(&app).await
        {
            return Ok(false);
        }
        patch = settings_patch::SettingsPatch::model_and_language(&settings);
        settings = change.applied(settings, fresh);
        remember = change.remember;
        language_choice = change.language_choice;
        guarded_selection = Some(current);
    } else {
        let mut effective = fresh;
        patch.apply_to(&mut effective);
        settings = effective;
    }
    let old_speech_language = stored_speech_language();
    let (old_engine, old_model) = stored_selection();
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let nano_metal_was_serving = app
        .try_state::<ParakeetManager>()
        .is_some_and(|parakeet| parakeet.nano_metal_serves(&app, &old_model));

    // Check if model, recording mode, onboarding, and pill indicator mode changed

    let old_onboarding_completed = store
        .get("onboarding_completed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let old_pill_indicator_mode = store
        .get("pill_indicator_mode")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| Settings::default().pill_indicator_mode);
    let old_pill_indicator_position = store
        .get("pill_indicator_position")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| Settings::default().pill_indicator_position);
    let old_pill_indicator_offset = store
        .get("pill_indicator_offset")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or_else(|| Settings::default().pill_indicator_offset);
    let old_transcription_acceleration = normalize_stored_transcription_acceleration(
        store
            .get("transcription_acceleration")
            .and_then(|v| v.as_str().map(str::to_owned))
            .as_deref(),
    );
    let stored_update_channel = store
        .get("update_channel")
        .and_then(|value| value.as_str().map(str::to_owned));
    let stored_update_channel_explicit = store
        .get(UPDATE_CHANNEL_EXPLICIT_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let normalized_transcription_acceleration =
        normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));

    // Checked now, written only at the commit point below, so a save that fails
    // before then never leaves recording keys staged in the shared store.
    // The settings carry every key as the caller last read it; a recording key
    // is written only when this action changed it, so a save made from an
    // older copy never puts back a shortcut saved since.
    let next_recording_keys = |saved: &crate::trigger::policy::RecordingKeys| {
        if exact_recording_keys {
            return Ok(crate::trigger::policy::RecordingKeys {
                hotkey: settings.hotkey.clone(),
                recording_mode: settings.recording_mode.clone(),
                use_different_ptt_key: settings.use_different_ptt_key,
                ptt_hotkey: settings.ptt_hotkey.clone(),
                ..saved.clone()
            });
        }
        Ok(recording_keys_changed_by(
            &settings,
            changed_keys.as_deref().unwrap_or_default(),
            saved,
        ))
    };
    crate::trigger::policy::check_recording_keys_now(&app, next_recording_keys)?;
    // Preserve the only copy if migration or secure-store access failed.
    let drop_legacy_sharing_password = store.get("sharing_password").is_none()
        || matches!(
            crate::secure_store::secure_get(&app, super::remote::SHARING_PASSWORD_KEY),
            Ok(Some(_))
        );

    // The sharing settings live in another file, saved first so a failure
    // there leaves every setting as it was.
    let mut remote_port_change = None;
    let persist_remote = |remote: &RemoteSettings| {
        save_remote_settings(R::native(&app).ok_or(SETTINGS_NOT_SAVED)?, remote)
    };
    if let (Some(port), Some(remote_state)) = (
        patch.sharing_port.flatten(),
        app.try_state::<AsyncMutex<RemoteSettings>>(),
    ) {
        let mut remote_settings = remote_state.lock().await;
        let previous = remote_settings.server_config.port;
        remote_settings.server_config.port = port;
        if persist_remote(&remote_settings).is_err() {
            remote_settings.server_config.port = previous;
            log::warn!("Settings: the sharing settings could not be written; nothing changed");
            return Err(SETTINGS_NOT_SAVED.to_string());
        }
        remote_port_change = Some((previous, remote_settings.server_config.port));
    }

    // Every setting this action owns, recording keys included, is staged and
    // written in one save: it lands whole or not at all.
    let consent_guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
        .lock()
        .await;
    // A guarded change is checked again with nothing left to wait on before
    // staging: a model, language or source chosen while this save waited voids it.
    let still_holds = match &guarded_selection {
        Some(selection) => {
            !crate::commands::speech_language::is_remote(&app).await
                && stored_selection() == *selection
                && stored_speech_language() == old_speech_language
        }
        None => true,
    };
    let validated_speech_language = validate_language(Some(&settings.speech_language));
    let update_channel_explicit = update_channel_explicit.unwrap_or(false);
    let commit = || {
        crate::trigger::policy::write_recording_keys_with_changes(
            &app,
            next_recording_keys,
            |store| {
                let context = settings_patch::PatchWriteContext {
                    builtin_polish_at_start,
                    // Checked under the same writer lock as the immediate off.
                    builtin_polish_changed: polish_changed
                        && polish_epoch == BUILTIN_POLISH_OFF_EPOCH.load(Ordering::Acquire),
                    stored_update_channel,
                    stored_update_channel_explicit,
                    update_channel_explicit,
                    drop_legacy_sharing_password,
                    migrate_legacy_keys: true,
                };
                let mut changes = patch.store_changes(store, &settings, &context);
                changes.extend(generic_migration_changes(store));
                changes
            },
            SETTINGS_NOT_SAVED,
        )
    };
    let committed = still_holds
        .then(|| crate::commands::engine_switch::while_choice_is_current(language_choice, commit))
        .flatten();
    drop(consent_guard);
    if !matches!(committed, Some(Ok(_))) {
        drop(immediate_polish_off.take());
        if committed.is_some() {
            crate::commands::audio::invalidate_recording_config_cache(&app).await;
        }
        // Put back the port this save wrote, unless a later change replaced it.
        if let (Some((previous, written)), Some(remote_state)) = (
            remote_port_change,
            app.try_state::<AsyncMutex<RemoteSettings>>(),
        ) {
            let mut remote_settings = remote_state.lock().await;
            if written != previous && remote_settings.server_config.port == written {
                remote_settings.server_config.port = previous;
                if persist_remote(&remote_settings).is_err() {
                    log::warn!("Sharing port could not be put back after a failed settings save");
                }
            }
        }
        // None: the guarded change no longer holds, so nothing was saved.
        return committed.map_or(Ok(false), |result| result.map(|_| false));
    }
    if (patch.learned_tone_enabled.is_some() || patch.polish_keep_words.is_some())
        && !crate::writing::tone::enabled(&app)
    {
        crate::writing::tone::discard_pending(&app);
    }
    if let Some(guard) = immediate_polish_off.take() {
        guard.commit();
    }
    if let Some(remote) = app.try_state::<AsyncMutex<RemoteSettings>>() {
        let mut remote = remote.lock().await;
        remote.direct_provider = crate::commands::audio::route::stored_provider(&app);
        if let Some(keys) = changed_keys.as_deref() {
            remote.confirm_model_choice(keys, &settings.current_model);
        }
    }
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    let Some(app) = R::native(&app).cloned() else {
        return Ok(true);
    };
    crate::local_polish::labs::sync_admission(&app);
    // The save is committed: a switch it made is remembered for Undo, any other
    // model change makes the last one stale, and a new language alone voids it too.
    if old_model != settings.current_model || old_engine != settings.current_model_engine {
        crate::commands::engine_switch::remember(&app, remember);
    } else if old_speech_language != validated_speech_language {
        crate::commands::engine_switch::remember(&app, None);
    }

    crate::trigger::engine_host::rebuild_engine_bindings(&app);

    if old_transcription_acceleration != normalized_transcription_acceleration {
        log::info!(
            "Transcription acceleration updated: {} -> {}",
            old_transcription_acceleration,
            normalized_transcription_acceleration
        );
    }

    crate::menu::runtime::refresh(&app);

    // Preload new model and update tray menu if model changed
    let is_parakeet_engine = settings.current_model_engine == "parakeet";
    let is_cloud_engine =
        crate::cloud_stt::CloudProvider::from_id(&settings.current_model_engine).is_some();

    // At the model preload: the Nano Metal pilot is active only while the
    // model and language suit it, and only one engine's model is resident.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(parakeet) = app.try_state::<ParakeetManager>() {
        let serving = parakeet.nano_metal_serves(&app, &settings.current_model);
        if serving && !nano_metal_was_serving {
            parakeet.unload_coreml_if_idle().await;
        } else if !serving && nano_metal_was_serving {
            let released = parakeet.release_nano_metal().await;
            if released && is_parakeet_engine && old_model == settings.current_model {
                crate::parakeet::preload::selected_in_background(
                    app.clone(),
                    settings.current_model.clone(),
                );
            }
        }
    }

    if !settings.current_model.is_empty() && old_model != settings.current_model {
        use crate::commands::model::preload_model;
        use tauri::async_runtime::RwLock as AsyncRwLock;

        log::info!(
            "Model changed from '{}' to '{}', preloading new model and updating tray menu",
            old_model,
            settings.current_model
        );

        if is_parakeet_engine {
            // Warm the selected Parakeet model in the background.
            let app_clone = app.clone();
            let model_name = settings.current_model.clone();
            crate::parakeet::preload::selected_in_background(app_clone, model_name);
        } else if !is_cloud_engine {
            // Preload the new Whisper model
            let app_clone = app.clone();
            let model_name = settings.current_model.clone();
            tokio::spawn(async move {
                let whisper_state =
                    app_clone.state::<AsyncRwLock<crate::whisper::manager::WhisperManager>>();
                match preload_model(app_clone.clone(), model_name.clone(), whisper_state).await {
                    Ok(_) => log::info!("Successfully preloaded new model: {}", model_name),
                    Err(e) => log::warn!(
                        "Failed to preload new model: {}",
                        crate::utils::ring_log::redact_all_paths(&e)
                    ),
                }
            });
        } else {
            log::info!(
                "Skipping preload for {} engine selection",
                settings.current_model_engine
            );
        }

        // Update the sharing server's model if it's running
        sync_running_sharing_server_to_model(
            &app,
            &settings.current_model,
            &settings.current_model_engine,
        )
        .await?;

        // Emit model-changed event so frontend can refresh remote server status
        if let Err(e) = app.emit(
            "model-changed",
            json!({
                "model": settings.current_model,
                "engine": settings.current_model_engine
            }),
        ) {
            log::warn!("Failed to emit model-changed event: {}", e);
        }
    }

    // If onboarding just completed, try to start device watcher
    if !old_onboarding_completed && settings.onboarding_completed {
        log::info!("Onboarding just completed, checking if device watcher should start");
        try_start_device_watcher_if_ready(&app).await;
    }

    // Handle pill window visibility when pill_indicator_mode setting changes
    if old_pill_indicator_mode != settings.pill_indicator_mode
        || (!old_onboarding_completed && settings.onboarding_completed)
    {
        let app_state = app.state::<crate::AppState>();
        let current_state = app_state.get_current_state();
        let is_idle = matches!(current_state, crate::RecordingState::Idle);
        log::info!(
            "pill_visibility: mode change '{}' -> '{}' (state={:?})",
            old_pill_indicator_mode,
            settings.pill_indicator_mode,
            current_state
        );

        // Determine if pill should be visible based on new mode and current state
        let should_show = match settings.pill_indicator_mode.as_str() {
            "never" => false,
            "always" => settings.onboarding_completed,
            "when_recording" => !is_idle, // Show only when recording
            _ => !is_idle,                // Default to when_recording behavior
        };
        log::info!(
            "pill_visibility: mode change computed should_show={}",
            should_show
        );

        if should_show {
            if let Err(e) = crate::commands::window::show_pill_widget(app.clone()).await {
                log::warn!("Failed to show pill window: {}", e);
            }
        } else if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
            log::warn!("Failed to hide pill window: {}", e);
        }
    }

    // Handle pill window position when pill_indicator_position setting changes
    // We need to recreate the pill window at the new position since repositioning doesn't work reliably
    if old_pill_indicator_position != settings.pill_indicator_position {
        log::info!(
            "Pill indicator position changed from '{}' to '{}'",
            old_pill_indicator_position,
            settings.pill_indicator_position
        );

        // Check if pill should be visible based on current mode
        let should_show = match settings.pill_indicator_mode.as_str() {
            "never" => false,
            "always" => settings.onboarding_completed,
            "when_recording" => {
                let app_state = app.state::<crate::AppState>();
                let current_state = app_state.get_current_state();
                !matches!(current_state, crate::RecordingState::Idle)
            }
            _ => false,
        };

        if should_show {
            // Close and recreate the pill window at the new position
            if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
                log::warn!("Failed to hide pill window for position change: {}", e);
            }
            if let Err(e) = crate::commands::window::show_pill_widget(app.clone()).await {
                log::warn!("Failed to show pill window at new position: {}", e);
            }
            log::info!(
                "Recreated pill window at new position: {}",
                settings.pill_indicator_position
            );
        }
    }

    // Handle pill window offset change - reposition the pill window
    if old_pill_indicator_offset != settings.pill_indicator_offset {
        log::info!(
            "Pill indicator offset changed from {} to {}",
            old_pill_indicator_offset,
            settings.pill_indicator_offset
        );

        // Reposition the pill window if it's currently visible
        let app_state = app.state::<crate::AppState>();
        if let Some(window_manager) = app_state.get_window_manager() {
            if window_manager.has_pill_window() {
                window_manager
                    .reposition_floating_windows_with_position(&settings.pill_indicator_position);
                log::info!(
                    "Repositioned pill window with new offset: {}",
                    settings.pill_indicator_offset
                );
            }
        }
    }

    // Emit settings-changed event so all windows (including pill) can refresh their settings
    if let Err(e) = app.emit("settings-changed", ()) {
        log::warn!("Failed to emit settings-changed event: {}", e);
    }

    Ok(true)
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

#[tauri::command]
pub async fn set_global_shortcut(app: AppHandle, shortcut: String) -> Result<(), String> {
    log::info!(
        "Updating global shortcut ({})",
        if shortcut.is_empty() { "clear" } else { "set" }
    );

    if shortcut.len() > 100 {
        log::error!("Invalid shortcut format: too long");
        return Err("Invalid shortcut format".to_string());
    }

    // Saves inside the writer lock; a failed save is rolled back there, so
    // rebuild_engine_bindings cannot apply a change that was not persisted.
    crate::trigger::policy::write_recording_keys(&app, |saved| {
        Ok(crate::trigger::policy::RecordingKeys {
            hotkey: shortcut,
            ..saved.clone()
        })
    })?;

    crate::trigger::engine_host::rebuild_engine_bindings(&app);
    log::info!("Successfully updated global shortcut");

    Ok(())
}

#[derive(Serialize)]
pub struct LanguageInfo {
    pub code: String,
    pub name: String,
}

#[tauri::command]
pub async fn get_supported_languages() -> Result<Vec<LanguageInfo>, String> {
    let mut languages: Vec<LanguageInfo> = SUPPORTED_LANGUAGES
        .iter()
        .map(|(code, lang)| LanguageInfo {
            code: code.to_string(),
            name: lang.name.to_string(),
        })
        .collect();

    // Sort by name for better UX (auto-detect removed)
    languages.sort_by(|a, b| a.name.cmp(&b.name));

    Ok(languages)
}

#[tauri::command]
pub async fn set_model_from_tray(app: AppHandle, model_name: String) -> Result<(), String> {
    use crate::commands::remote::selection::{select, Selection};
    let target = match model_name.strip_prefix("remote_") {
        Some(id) => Selection::TrayPeer(id),
        None => Selection::TrayModel(&model_name),
    };
    select(
        &app,
        &app.state::<AsyncMutex<RemoteSettings>>(),
        app.try_state::<AsyncMutex<RemoteServerManager>>()
            .as_deref(),
        target,
    )
    .await?;
    if matches!(target, Selection::TrayPeer(_)) {
        return Ok(());
    }

    // Get current settings
    let mut settings = get_settings(app.clone()).await?;

    let engine = if let Some(p) = crate::cloud_stt::CloudProvider::from_id(&model_name) {
        p.id().to_string()
    } else {
        let whisper_state = app.state::<tauri::async_runtime::RwLock<WhisperManager>>();
        let whisper_has = {
            let guard = whisper_state.read().await;
            guard.get_models_status().contains_key(&model_name)
        };

        if whisper_has {
            "whisper".to_string()
        } else {
            let parakeet_manager = app.state::<ParakeetManager>();
            let is_parakeet = parakeet_manager
                .list_models()
                .into_iter()
                .any(|m| m.name == model_name);
            if is_parakeet {
                "parakeet".to_string()
            } else {
                log::warn!(
                    "set_model_from_tray: model '{}' not found in registries; defaulting to whisper",
                    model_name
                );
                "whisper".to_string()
            }
        }
    };

    // Update the model
    settings.current_model = model_name.clone();
    settings.current_model_engine = engine.clone();
    // Save settings (this will also preload the model)
    save_settings(
        app.clone(),
        settings,
        None,
        Some(vec!["current_model".into(), "current_model_engine".into()]),
    )
    .await?;

    // Keep a running sharing server truthful after the selected model changes
    sync_running_sharing_server_to_model(&app, &model_name, &engine).await?;

    // Update the tray menu to reflect the new selection
    update_tray_menu(app.clone()).await?;

    // Emit event to update UI only after successful tray menu update
    if let Err(e) = app.emit(
        "model-changed",
        json!({
            "model": model_name,
            "engine": engine
        }),
    ) {
        log::warn!("Failed to emit model-changed event: {}", e);
        // Return error to caller so they know the UI might be out of sync
        return Err(format!("Failed to emit model-changed event: {}", e));
    }

    Ok(())
}

/// Increment the tray menu generation and return the new value.
/// Used by callers who want to spawn background updates.
#[cfg(test)]
fn save_pill_indicator_mode<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>, mode: &str) {
    store.set("pill_indicator_mode", json!(mode));
    store.delete("show_pill_indicator");
}

pub fn next_tray_menu_generation() -> u64 {
    TRAY_MENU_GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Get the current tray menu generation.
pub fn current_tray_menu_generation() -> u64 {
    TRAY_MENU_GENERATION.load(Ordering::SeqCst)
}

#[tauri::command]
pub async fn update_tray_menu(app: AppHandle) -> Result<(), String> {
    update_tray_menu_with_generation(app, Some(next_tray_menu_generation())).await
}

/// Update tray menu with optional generation check.
/// If generation is provided, the update will be skipped if a newer generation was requested.
pub async fn update_tray_menu_with_generation(
    app: AppHandle,
    my_generation: Option<u64>,
) -> Result<(), String> {
    use std::time::Instant;
    let start_time = Instant::now();

    let gen_info = my_generation
        .map(|g| format!(" (gen={})", g))
        .unwrap_or_default();
    log::debug!("⏱️ [TRAY TIMING] update_tray_menu called{}", gen_info);

    let generation = my_generation.unwrap_or_else(next_tray_menu_generation);
    if !crate::menu::refresh::wait_for_latest(&TRAY_MENU_GENERATION, generation).await {
        return Ok(());
    }

    // Build the new menu
    log::debug!(
        "⏱️ [TRAY TIMING] Building tray menu...{} (+{}ms)",
        gen_info,
        start_time.elapsed().as_millis()
    );
    let Some(new_menu) = crate::menu::tray::build_tray_menu_if_current(&app, generation)
        .await
        .map_err(|e| format!("Failed to build tray menu: {}", e))?
    else {
        return Ok(());
    };
    log::debug!(
        "⏱️ [TRAY TIMING] Tray menu built{} (+{}ms)",
        gen_info,
        start_time.elapsed().as_millis()
    );

    // Check if this update is still current (if generation was provided)
    if let Some(my_gen) = my_generation {
        let current_gen = current_tray_menu_generation();
        if my_gen < current_gen {
            log::debug!(
                "⏱️ [TRAY TIMING] Skipping stale tray menu update (gen={} < current={})",
                my_gen,
                current_gen
            );
            return Ok(());
        }
    }

    if generation != current_tray_menu_generation() {
        return Ok(());
    }

    // Update the tray menu
    if let Some(tray) = app.tray_by_id("main") {
        log::debug!(
            "⏱️ [TRAY TIMING] Setting tray menu...{} (+{}ms)",
            gen_info,
            start_time.elapsed().as_millis()
        );
        tray.set_menu(Some(new_menu.clone()))
            .map_err(|e| format!("Failed to set tray menu: {}", e))?;
        crate::menu::runtime::install(&new_menu);
        log::debug!(
            "⏱️ [TRAY TIMING] Tray menu set{} - total: {}ms",
            gen_info,
            start_time.elapsed().as_millis()
        );
    } else {
        log::warn!("Tray icon not found");
    }

    Ok(())
}

/// Set the selected microphone device
#[tauri::command]
pub async fn set_audio_device(app: AppHandle, device_name: Option<String>) -> Result<(), String> {
    log::info!("Changing audio device");

    if get_settings(app.clone()).await?.selected_microphone == device_name {
        return Ok(());
    }

    // Use cancellation, not a bare recorder stop: it owns capture-file release,
    // writer finalization, media restoration and the recording generation.
    let recorder_state = app.state::<crate::commands::audio::RecorderState>();
    let recording = recorder_state
        .inner()
        .0
        .lock()
        .map_err(|e| format!("Failed to acquire recorder lock: {}", e))?
        .is_recording();
    if recording {
        // The take is cancelled (stop rules unchanged); say so instead of
        // leaving the island on a capture that no longer exists.
        let generation = crate::commands::audio::current_recording_generation();
        log::info!("Cancelling the current take because the microphone changed");
        crate::commands::audio::cancel_recording(app.clone()).await?;
        crate::outcome::present(
            &app,
            crate::outcome::Scope::take(generation),
            crate::outcome::Outcome::TakeEnded(crate::outcome::TakeEnded::MicrophoneChanged),
        );
    }

    save_quick_setting(&app, QuickSetting::Microphone(device_name)).await?;

    // Update tray menu to reflect the change
    update_tray_menu(app.clone()).await?;

    // Emit event to notify frontend - just emit a signal, frontend will reload settings
    if let Err(e) = app.emit("audio-device-changed", ()) {
        log::warn!("Failed to emit audio-device-changed event: {}", e);
    }

    log::info!("Audio device changed");
    Ok(())
}

/// Get the current autostart status from the OS.
/// Returns the actual OS-level autostart enabled state.
#[tauri::command]
pub async fn get_autostart_status(app: AppHandle) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();
    autolaunch.is_enabled().map_err(|e| {
        log::warn!("Failed to check autostart status: {}", e);
        e.to_string()
    })
}

/// Set autostart enabled/disabled at the OS level and persist the actual state.
/// Returns the actual OS-level state after the mutation (may differ from requested
/// if the OS call failed).
#[tauri::command]
pub async fn set_autostart(app: AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let autolaunch = app.autolaunch();

    if enabled {
        if let Err(e) = autolaunch.enable() {
            log::warn!("Failed to enable autostart: {}", e);
        }
    } else if let Err(e) = autolaunch.disable() {
        log::warn!("Failed to disable autostart: {}", e);
    }

    // Query actual state — the OS mutation may have failed silently.
    let actual = autolaunch.is_enabled().map_err(|e| {
        log::warn!("Failed to verify autostart state after mutation: {}", e);
        e.to_string()
    })?;

    // Persist actual state to settings store.
    let store = app.store("settings").map_err(|e| e.to_string())?;
    store.set("launch_at_startup", json!(actual));

    log::info!("Autostart set: requested={}, actual={}", enabled, actual);

    Ok(actual)
}

#[tauri::command]
pub async fn get_transcription_acceleration_status(
    app: AppHandle,
) -> Result<crate::whisper::gpu_sidecar::AccelerationRuntimeStatus, String> {
    let settings = get_settings(app.clone()).await?;
    let mode =
        normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));

    if mode == "cpu" {
        return Ok(crate::whisper::gpu_sidecar::AccelerationRuntimeStatus {
            mode,
            effective_backend: "cpu".to_string(),
            gpu_available: None,
            message: "CPU mode is selected. GPU acceleration will not be used.".to_string(),
            last_error: None,
            diagnostic_code: "cpu_selected".to_string(),
            recommended_action: "none".to_string(),
        });
    }

    #[cfg(not(target_os = "windows"))]
    {
        Ok(crate::whisper::gpu_sidecar::AccelerationRuntimeStatus {
            mode,
            effective_backend: if cfg!(target_os = "macos") {
                "metal".to_string()
            } else {
                "cpu".to_string()
            },
            gpu_available: None,
            message: "This acceleration setting applies to Windows Vulkan builds.".to_string(),
            last_error: None,
            diagnostic_code: "unsupported_platform".to_string(),
            recommended_action: "none".to_string(),
        })
    }

    #[cfg(target_os = "windows")]
    {
        let client = app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>();
        let mut status = client.status().await;
        status.mode = mode;
        Ok(status)
    }
}

#[tauri::command]
pub async fn test_transcription_acceleration(
    app: AppHandle,
) -> Result<crate::whisper::gpu_sidecar::AccelerationRuntimeStatus, String> {
    #[cfg(not(target_os = "windows"))]
    {
        get_transcription_acceleration_status(app).await
    }

    #[cfg(target_os = "windows")]
    {
        let settings = get_settings(app.clone()).await?;
        if settings.current_model_engine != "whisper" {
            return Err(
                "GPU acceleration testing is only available for local Whisper models.".to_string(),
            );
        }

        let whisper_state = app.state::<tauri::async_runtime::RwLock<WhisperManager>>();
        let model_path = {
            let manager = whisper_state.read().await;
            manager
                .get_model_path(&settings.current_model)
                .ok_or_else(|| {
                    "Select or download a local Whisper model before testing GPU acceleration."
                        .to_string()
                })?
        };

        let mode =
            normalize_stored_transcription_acceleration(Some(&settings.transcription_acceleration));
        let client = app.state::<crate::whisper::gpu_sidecar::GpuSidecarClient>();
        // Unload the failed sidecar (mirror transcription/warm-preload) so its model doesn't stay resident.
        if let Err(error) = client.probe(&app, &model_path, &mode).await {
            client.abort_active_process().await;
            return Err(error);
        }
        Ok(client.status().await)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        get_autostart_status, normalize_settings_mode, recording_retention_days_from_legacy_count,
        recording_retention_days_to_value, resolve_pill_indicator_mode, set_autostart,
        update_channel_to_persist,
    };
    use crate::commands::updater::UpdateChannel;
    use serde_json::json;

    #[test]
    fn saving_visibility_deletes_the_legacy_key() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .build()
                .unwrap();
        store.set("show_pill_indicator", json!(true));
        super::save_pill_indicator_mode(&store, "never");
        assert_eq!(store.get("pill_indicator_mode"), Some(json!("never")));
        assert!(store.get("show_pill_indicator").is_none());
        store.save().unwrap();
    }
    #[test]
    fn resolve_pill_indicator_mode_prefers_new_value() {
        let resolved = resolve_pill_indicator_mode(
            Some("always".to_string()),
            Some(false),
            "when_recording".to_string(),
        );

        assert_eq!(resolved, "always");
    }

    #[test]
    fn resolve_pill_indicator_mode_migrates_legacy_true() {
        let resolved = resolve_pill_indicator_mode(None, Some(true), "when_recording".to_string());

        assert_eq!(resolved, "always");
    }

    #[test]
    fn resolve_pill_indicator_mode_migrates_legacy_false() {
        let resolved = resolve_pill_indicator_mode(None, Some(false), "when_recording".to_string());

        assert_eq!(resolved, "when_recording");
    }

    #[test]
    fn resolve_pill_indicator_mode_uses_default() {
        let resolved =
            resolve_pill_indicator_mode(None, None, super::Settings::default().pill_indicator_mode);
        assert_eq!(resolved, "always");
        assert_eq!(
            resolve_pill_indicator_mode(
                Some("when_recording".into()),
                None,
                super::Settings::default().pill_indicator_mode
            ),
            "when_recording"
        );
    }

    #[test]
    fn settings_mode_accepts_advanced_and_falls_back_to_recommended() {
        assert_eq!(normalize_settings_mode(Some("advanced")), "recommended");
        assert_eq!(normalize_settings_mode(Some("recommended")), "recommended");
        assert_eq!(normalize_settings_mode(Some("invalid")), "recommended");
        assert_eq!(normalize_settings_mode(None), "recommended");
    }

    /// Verify the autostart command functions exist and compile.
    /// Compilation IS the test: if the functions don't exist or have
    /// wrong signatures, the imports and generate_handler! macro will fail.
    #[test]
    fn test_autostart_commands_exist() {
        // Binding to a static reference proves the function items exist
        // at the expected path. The Tauri generate_handler! macro does
        // further compile-time signature validation in lib.rs.
        let _get = get_autostart_status;
        let _set = set_autostart;
    }

    #[test]
    fn recording_retention_days_none_saves_as_null() {
        assert_eq!(
            recording_retention_days_to_value(None),
            serde_json::Value::Null
        );
    }

    #[test]
    fn recording_retention_days_some_saves_as_number() {
        assert_eq!(recording_retention_days_to_value(Some(30)), json!(30));
    }

    #[test]
    fn recording_retention_days_migrates_legacy_counts_conservatively() {
        assert_eq!(recording_retention_days_from_legacy_count(25), Some(7));
        assert_eq!(recording_retention_days_from_legacy_count(50), Some(30));
        assert_eq!(recording_retention_days_from_legacy_count(100), Some(90));
    }

    #[test]
    fn recording_retention_days_legacy_unlimited_counts_keep_forever() {
        assert_eq!(recording_retention_days_from_legacy_count(0), None);
        assert_eq!(recording_retention_days_from_legacy_count(250), None);
        assert_eq!(recording_retention_days_from_legacy_count(1), None);
    }
    #[test]
    fn legacy_implicit_stable_channel_is_removed() {
        assert_eq!(
            update_channel_to_persist(Some("stable"), false, false, UpdateChannel::Stable,),
            None
        );
    }

    #[test]
    fn explicit_and_legacy_beta_channels_remain_authoritative() {
        assert_eq!(
            update_channel_to_persist(None, false, true, UpdateChannel::Stable),
            Some(UpdateChannel::Stable)
        );
        assert_eq!(
            update_channel_to_persist(Some("stable"), true, false, UpdateChannel::Stable,),
            Some(UpdateChannel::Stable)
        );
        assert_eq!(
            update_channel_to_persist(Some("beta"), false, false, UpdateChannel::Beta),
            Some(UpdateChannel::Beta)
        );
    }
}

#[cfg(test)]
mod consent_transaction_tests {
    use super::*;
    #[tokio::test]
    async fn generic_save_waits_for_opt_out_transaction_and_preserves_it() {
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings");
        let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
            .build()
            .unwrap();
        crate::telemetry::save_consent_values(&store, true, true);
        store.save().unwrap();
        // Pause the dedicated consent transaction with the generic save ready.
        let consent_guard = crate::commands::telemetry::CONSENT_MUTATION_LOCK
            .lock()
            .await;
        let generic = persist_generic_settings(&store);
        tokio::pin!(generic);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut generic)
                .await
                .is_err()
        );
        crate::telemetry::save_consent_values(&store, false, true);
        store.save().unwrap();
        drop(consent_guard);
        generic.await.unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["telemetry_enabled"], false);
        assert!(saved.get("telemetry_install_id").is_none());
        assert!(saved.get("analytics_install_id").is_none());
        assert_eq!(saved["privacy_consent_version"], 2);
    }
}
