use crate::commands::first_week::FirstWeekProgress;
use crate::commands::shortcuts;
use crate::commands::updater::UpdateChannel;
use crate::whisper::languages::{validate_language, SUPPORTED_LANGUAGES};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use super::recording_settings;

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
    pub recording_mode: String, // "toggle", "hybrid" or "push_to_talk"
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
    // Opt-in: let Gemini clean up speech itself (SMART) instead of VERBATIM.
    #[serde(default)]
    pub gemini_native_cleanup: bool,
    // Opt-in: stream OpenAI takes to its live model, which bills well above upload.
    #[serde(default)]
    pub openai_realtime_streaming: bool,
    #[serde(default)]
    pub gemini_live_streaming: bool,
    /// Keeps transcripts and audio on this computer: no cloud engines, cloud
    /// Polish, sync, analytics, update checks or network sharing.
    #[serde(default)]
    pub local_only_mode: bool,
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
            gemini_native_cleanup: false,
            openai_realtime_streaming: false,
            gemini_live_streaming: false,
            local_only_mode: false,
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

pub(super) fn normalize_settings_mode(value: Option<&str>) -> String {
    // Legacy adopter contract: pre-cutover stores may carry "advanced"; normalize it to "recommended".
    match value {
        Some("advanced") | Some("recommended") | None => default_settings_mode(),
        Some(_) => default_settings_mode(),
    }
}

pub(super) fn resolve_pill_indicator_style(stored: Option<String>) -> String {
    match stored.as_deref() {
        Some("compact" | "full") => stored.unwrap_or_default(),
        _ => default_pill_indicator_style(),
    }
}

fn default_update_channel() -> String {
    UpdateChannel::from_stored(None).as_str().to_string()
}

pub(super) fn update_channel_to_persist(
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

pub(crate) const OPENAI_REALTIME_STREAMING_KEY: &str = "openai_realtime_streaming";
pub(crate) const GEMINI_LIVE_STREAMING_KEY: &str = "gemini_live_streaming";

/// Off unless the user opted in.
#[cfg(test)]
pub(crate) fn read_openai_realtime_streaming<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(OPENAI_REALTIME_STREAMING_KEY))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Off unless the user opted in.
pub(crate) fn read_gemini_native_cleanup(app: &AppHandle) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get("gemini_native_cleanup"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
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
    let speech_language = crate::tinyasr::catalog::speech_code("tinyasr", speech_language);
    let mut normalized: Vec<String> = Vec::new();
    for code in std::iter::once(speech_language.to_string()).chain(spoken) {
        if (crate::whisper::languages::is_language_supported(&code)
            || matches!(code.as_str(), "ku" | "ky" | "or"))
            && !normalized.contains(&code)
        {
            normalized.push(code);
        }
    }
    normalized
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
