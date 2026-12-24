//! Privacy-safe settings and writing-profile export/import.
//!
//! The profile format is an explicit allowlist. Secrets, device-privilege
//! opt-ins, history, recordings, models and machine-local state have no fields
//! here and therefore cannot be exported or overwritten by an imported file.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use tauri::Runtime;
use tauri_plugin_store::StoreExt;

use crate::commands::settings::{self, Settings};
use crate::writing::{self, WritingSettings};

pub mod cli;
#[cfg(test)]
mod tests;

pub const PROFILE_SCHEMA_VERSION: u32 = 1;
pub const MAX_PROFILE_BYTES: usize = 2 * 1024 * 1024;

const VALID_ENHANCEMENT_PRESETS: &[&str] = &[
    "PersonalDictation",
    "CleanDictation",
    "Writing",
    "Notes",
    "Message",
    "Code",
    // Stored legacy names accepted by the app's own enhancement-options migration.
    "Default",
    "Coding",
    "Prompts",
    "Commit",
    "Email",
];

/// Portable settings keys. This list is also the write ownership list for a
/// Replace import; every machine/security setting is deliberately absent.
pub(crate) const PORTABLE_SETTING_KEYS: &[&str] = &[
    "hotkey",
    "recording_mode",
    "use_different_ptt_key",
    "ptt_hotkey",
    "auto_paste_transcription",
    "keep_transcription_in_clipboard",
    "pause_media_during_recording",
    "play_sound_on_recording",
    "play_sound_on_transcription_complete",
    "play_sound_on_paste_success",
    "save_recordings",
    "save_failed_recordings",
    "recording_retention_days",
    "transcription_cleanup_days",
    "current_model_engine",
    "current_model",
    "speech_language",
    "spoken_languages",
    "transcription_task",
    "final_text_language",
    "transcription_mode",
    "transcription_acceleration",
    "whisper_speed_mode",
    "transcript_paragraphs",
    "transcript_remove_fillers",
    "theme",
    "pill_indicator_mode",
    "pill_indicator_style",
    "pill_indicator_position",
    "pill_indicator_offset",
    "island_start_details",
    "island_live_words",
    "launch_at_startup",
    "check_updates_automatically",
    "update_channel",
    "polish_keep_words",
    "polish_context_enabled",
    "learned_tone_enabled",
    "starting_polish_style",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Replace,
    Merge,
}

/// The allowlisted, portable part of [`Settings`]. It intentionally is not a
/// raw Settings mirror: adding a field here is the privacy review gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortableSettings {
    pub hotkey: String,
    pub recording_mode: String,
    pub use_different_ptt_key: bool,
    pub ptt_hotkey: Option<String>,
    pub auto_paste_transcription: bool,
    pub keep_transcription_in_clipboard: bool,
    pub pause_media_during_recording: bool,
    pub play_sound_on_recording: bool,
    pub play_sound_on_transcription_complete: bool,
    pub play_sound_on_paste_success: bool,
    pub save_recordings: bool,
    pub save_failed_recordings: bool,
    pub recording_retention_days: Option<u32>,
    pub transcription_cleanup_days: Option<u32>,
    pub current_model_engine: String,
    pub current_model: String,
    pub speech_language: String,
    pub spoken_languages: Vec<String>,
    pub transcription_task: String,
    pub final_text_language: String,
    pub transcription_mode: String,
    pub transcription_acceleration: String,
    pub whisper_speed_mode: bool,
    pub transcript_paragraphs: bool,
    pub transcript_remove_fillers: bool,
    pub theme: String,
    pub pill_indicator_mode: String,
    pub pill_indicator_style: String,
    pub pill_indicator_position: String,
    pub pill_indicator_offset: u32,
    pub island_start_details: String,
    pub island_live_words: bool,
    pub launch_at_startup: bool,
    pub check_updates_automatically: bool,
    pub update_channel: String,
    pub polish_keep_words: bool,
    pub polish_context_enabled: bool,
    pub learned_tone_enabled: bool,
    pub starting_polish_style: Option<String>,
}

impl PortableSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            hotkey: settings.hotkey.clone(),
            recording_mode: settings.recording_mode.clone(),
            use_different_ptt_key: settings.use_different_ptt_key,
            ptt_hotkey: settings.ptt_hotkey.clone(),
            auto_paste_transcription: settings.auto_paste_transcription,
            keep_transcription_in_clipboard: settings.keep_transcription_in_clipboard,
            pause_media_during_recording: settings.pause_media_during_recording,
            play_sound_on_recording: settings.play_sound_on_recording,
            play_sound_on_transcription_complete: settings.play_sound_on_transcription_complete,
            play_sound_on_paste_success: settings.play_sound_on_paste_success,
            save_recordings: settings.save_recordings,
            save_failed_recordings: settings.save_failed_recordings,
            recording_retention_days: settings.recording_retention_days,
            transcription_cleanup_days: settings.transcription_cleanup_days,
            current_model_engine: settings.current_model_engine.clone(),
            current_model: settings.current_model.clone(),
            speech_language: settings.speech_language.clone(),
            spoken_languages: settings.spoken_languages.clone(),
            transcription_task: settings.transcription_task.clone(),
            final_text_language: settings.final_text_language.clone(),
            transcription_mode: settings.transcription_mode.clone(),
            transcription_acceleration: settings.transcription_acceleration.clone(),
            whisper_speed_mode: settings.whisper_speed_mode,
            transcript_paragraphs: settings.transcript_paragraphs,
            transcript_remove_fillers: settings.transcript_remove_fillers,
            theme: settings.theme.clone(),
            pill_indicator_mode: settings.pill_indicator_mode.clone(),
            pill_indicator_style: settings.pill_indicator_style.clone(),
            pill_indicator_position: settings.pill_indicator_position.clone(),
            pill_indicator_offset: settings.pill_indicator_offset,
            island_start_details: settings.island_start_details.clone(),
            island_live_words: settings.island_live_words,
            launch_at_startup: settings.launch_at_startup,
            check_updates_automatically: settings.check_updates_automatically,
            update_channel: settings.update_channel.clone(),
            polish_keep_words: settings.polish_keep_words,
            polish_context_enabled: settings.polish_context_enabled,
            learned_tone_enabled: settings.learned_tone_enabled,
            starting_polish_style: settings.starting_polish_style.clone(),
        }
    }

    pub fn apply_to(&self, settings: &mut Settings) {
        settings.hotkey = self.hotkey.clone();
        settings.recording_mode = self.recording_mode.clone();
        settings.use_different_ptt_key = self.use_different_ptt_key;
        settings.ptt_hotkey = self.ptt_hotkey.clone();
        settings.auto_paste_transcription = self.auto_paste_transcription;
        settings.keep_transcription_in_clipboard = self.keep_transcription_in_clipboard;
        settings.pause_media_during_recording = self.pause_media_during_recording;
        settings.play_sound_on_recording = self.play_sound_on_recording;
        settings.play_sound_on_transcription_complete = self.play_sound_on_transcription_complete;
        settings.play_sound_on_paste_success = self.play_sound_on_paste_success;
        settings.save_recordings = self.save_recordings;
        settings.save_failed_recordings = self.save_failed_recordings;
        settings.recording_retention_days = self.recording_retention_days;
        settings.transcription_cleanup_days = self.transcription_cleanup_days;
        settings.current_model_engine = self.current_model_engine.clone();
        settings.current_model = self.current_model.clone();
        settings.speech_language = self.speech_language.clone();
        settings.spoken_languages = self.spoken_languages.clone();
        settings.transcription_task = self.transcription_task.clone();
        settings.final_text_language = self.final_text_language.clone();
        settings.transcription_mode = self.transcription_mode.clone();
        settings.transcription_acceleration = self.transcription_acceleration.clone();
        settings.whisper_speed_mode = self.whisper_speed_mode;
        settings.transcript_paragraphs = self.transcript_paragraphs;
        settings.transcript_remove_fillers = self.transcript_remove_fillers;
        settings.theme = self.theme.clone();
        settings.pill_indicator_mode = self.pill_indicator_mode.clone();
        settings.pill_indicator_style = self.pill_indicator_style.clone();
        settings.pill_indicator_position = self.pill_indicator_position.clone();
        settings.pill_indicator_offset = self.pill_indicator_offset;
        settings.island_start_details = self.island_start_details.clone();
        settings.island_live_words = self.island_live_words;
        settings.launch_at_startup = self.launch_at_startup;
        settings.check_updates_automatically = self.check_updates_automatically;
        settings.update_channel = self.update_channel.clone();
        settings.polish_keep_words = self.polish_keep_words;
        settings.polish_context_enabled = self.polish_context_enabled;
        settings.learned_tone_enabled = self.learned_tone_enabled;
        settings.starting_polish_style = self.starting_polish_style.clone();
    }
}

impl Default for PortableSettings {
    fn default() -> Self {
        Self::from_settings(&Settings::default())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileBundle {
    pub schema_version: u32,
    pub exported_by_version: String,
    pub exported_at_utc: String,
    pub settings: PortableSettings,
    pub writing: WritingSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enhancement_preset: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedProfile {
    pub(crate) bundle: ProfileBundle,
    pub(crate) warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfilePreview {
    pub schema_version: u32,
    pub exported_by_version: String,
    pub exported_at_utc: String,
    pub custom_word_count: usize,
    pub replacement_count: usize,
    pub snippet_count: usize,
    pub app_rule_count: usize,
    pub dictionary_pack_count: usize,
    pub hotkey: String,
    pub hotkey_changed: bool,
    pub engine: String,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileImportResult {
    pub mode: ImportMode,
    pub custom_word_count: usize,
    pub replacement_count: usize,
    pub snippet_count: usize,
    pub app_rule_count: usize,
    pub dictionary_pack_count: usize,
    pub hotkey_changed: bool,
    pub warnings: Vec<String>,
}

fn canonical_enhancement_preset(value: &str) -> Option<crate::ai::prompts::EnhancementPreset> {
    VALID_ENHANCEMENT_PRESETS
        .contains(&value)
        .then(|| crate::ai::prompts::migrate_preset_str(value, false))
}

fn enhancement_preset_name(preset: crate::ai::prompts::EnhancementPreset) -> Option<String> {
    serde_json::to_value(preset)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
}

fn canonical_engine(value: &str) -> Option<String> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized == "whisper" || normalized == "parakeet" {
        return Some(normalized);
    }
    crate::cloud_stt::CloudProvider::from_id(&normalized).map(|provider| provider.id().to_string())
}

/// Parse and validate a profile payload. Error messages deliberately carry no
/// profile contents, dictionary entries or file paths.
pub(crate) fn parse_profile(raw_json: &str) -> Result<ParsedProfile, String> {
    if raw_json.len() > MAX_PROFILE_BYTES {
        return Err("This profile is too large. Voicetypr profiles may be at most 2 MiB.".into());
    }
    let mut bundle: ProfileBundle = serde_json::from_str(raw_json)
        .map_err(|_| "This file is not a valid Voicetypr profile.".to_string())?;
    if bundle.schema_version != PROFILE_SCHEMA_VERSION {
        return Err(format!(
            "Unsupported profile schema version {}. This Voicetypr supports schema version {}.",
            bundle.schema_version, PROFILE_SCHEMA_VERSION
        ));
    }

    let mut warnings = Vec::new();
    bundle.writing = bundle.writing.sanitize();

    match canonical_engine(&bundle.settings.current_model_engine) {
        Some(engine) => bundle.settings.current_model_engine = engine,
        None => {
            warnings.push(
                "The profile's speech engine is not recognized. Whisper and automatic model selection will be used instead."
                    .to_string(),
            );
            bundle.settings.current_model_engine = "whisper".to_string();
            bundle.settings.current_model.clear();
        }
    }

    if let Some(preset) = bundle.enhancement_preset.as_deref() {
        if let Some(canonical) = canonical_enhancement_preset(preset) {
            bundle.enhancement_preset = enhancement_preset_name(canonical);
        } else {
            bundle.enhancement_preset = None;
            warnings.push("The profile's Polish preset is not recognized and was ignored.".into());
        }
    }

    Ok(ParsedProfile { bundle, warnings })
}

fn counts(writing: &WritingSettings) -> (usize, usize, usize, usize, usize) {
    (
        writing.custom_words.len(),
        writing.replacements.len(),
        writing.snippets.len(),
        writing.app_formatting_rules.len(),
        writing.enabled_dictionary_packs.len(),
    )
}

fn preview_for(parsed: &ParsedProfile, current: &Settings) -> ProfilePreview {
    let (
        custom_word_count,
        replacement_count,
        snippet_count,
        app_rule_count,
        dictionary_pack_count,
    ) = counts(&parsed.bundle.writing);
    ProfilePreview {
        schema_version: parsed.bundle.schema_version,
        exported_by_version: parsed.bundle.exported_by_version.clone(),
        exported_at_utc: parsed.bundle.exported_at_utc.clone(),
        custom_word_count,
        replacement_count,
        snippet_count,
        app_rule_count,
        dictionary_pack_count,
        hotkey: parsed.bundle.settings.hotkey.clone(),
        hotkey_changed: parsed.bundle.settings.hotkey != current.hotkey,
        engine: parsed.bundle.settings.current_model_engine.clone(),
        warnings: parsed.warnings.clone(),
    }
}

fn import_result(
    parsed: &ParsedProfile,
    current_before: &Settings,
    writing: &WritingSettings,
    mode: ImportMode,
) -> ProfileImportResult {
    let (
        custom_word_count,
        replacement_count,
        snippet_count,
        app_rule_count,
        dictionary_pack_count,
    ) = counts(writing);
    ProfileImportResult {
        mode,
        custom_word_count,
        replacement_count,
        snippet_count,
        app_rule_count,
        dictionary_pack_count,
        hotkey_changed: mode == ImportMode::Replace
            && parsed.bundle.settings.hotkey != current_before.hotkey,
        warnings: parsed.warnings.clone(),
    }
}

fn settings_snapshot<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<Settings, String> {
    let store = app.store("settings").map_err(|error| error.to_string())?;
    Ok(settings::settings_store::snapshot(app, &store))
}

fn stored_enhancement_preset<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<String> {
    let store = app.store("settings").ok()?;
    let preset = store.get("enhancement_options").and_then(|value| {
        value
            .get("preset")
            .and_then(|preset| preset.as_str())
            .map(str::to_owned)
    })?;
    canonical_enhancement_preset(&preset).and_then(enhancement_preset_name)
}

pub(crate) fn export_profile_bundle<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<ProfileBundle, String> {
    let settings = settings_snapshot(app)?;
    let writing = writing::load_writing_settings(app)?.sanitize();
    Ok(ProfileBundle {
        schema_version: PROFILE_SCHEMA_VERSION,
        exported_by_version: env!("CARGO_PKG_VERSION").to_string(),
        exported_at_utc: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        settings: PortableSettings::from_settings(&settings),
        writing,
        enhancement_preset: stored_enhancement_preset(app),
    })
}

pub(crate) fn export_profile_json<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<String, String> {
    serde_json::to_string_pretty(&export_profile_bundle(app)?)
        .map_err(|_| "The profile could not be serialized.".to_string())
}

pub(crate) fn inspect_profile<R: Runtime>(
    app: &tauri::AppHandle<R>,
    raw_json: &str,
) -> Result<ProfilePreview, String> {
    let parsed = parse_profile(raw_json)?;
    let current = settings_snapshot(app)?;
    Ok(preview_for(&parsed, &current))
}

/// A Replace import conceptually starts from defaults, then puts back only
/// machine-local and security-owned state before applying the portable payload.
pub(crate) fn replacement_settings(current: &Settings, portable: &PortableSettings) -> Settings {
    let mut next = Settings {
        onboarding_completed: current.onboarding_completed,
        first_week: current.first_week.clone(),
        selected_microphone: current.selected_microphone.clone(),
        pill_position: current.pill_position,
        sharing_port: current.sharing_port,
        sharing_password: current.sharing_password.clone(),
        allow_cli_dictation: current.allow_cli_dictation,
        allow_agent_audio_access: current.allow_agent_audio_access,
        gemini_native_cleanup: current.gemini_native_cleanup,
        openai_realtime_streaming: current.openai_realtime_streaming,
        telemetry_enabled: current.telemetry_enabled,
        builtin_polish_enabled: current.builtin_polish_enabled,
        labs_local_polish_enabled: current.labs_local_polish_enabled,
        labs_own_parakeet_v3: current.labs_own_parakeet_v3,
        labs_own_nano_metal: current.labs_own_nano_metal,
        labs_parakeet_vocabulary_bias: current.labs_parakeet_vocabulary_bias,
        settings_mode: current.settings_mode.clone(),
        ..Settings::default()
    };
    portable.apply_to(&mut next);
    next
}

fn normalized_key(value: &str) -> String {
    value.trim().to_lowercase()
}

fn upsert_custom_word(words: &mut Vec<writing::CustomWord>, incoming: writing::CustomWord) {
    let key = incoming.dedup_key();
    if let Some(existing) = words.iter_mut().find(|w| w.dedup_key() == key) {
        if existing.spoken_form.is_none() && incoming.spoken_form.is_some() {
            existing.spoken_form = incoming.spoken_form;
        }
        return;
    }
    words.push(incoming);
}

fn push_missing<T>(items: &mut Vec<T>, incoming: T, key: impl Fn(&T) -> String) {
    let incoming_key = key(&incoming);
    if items.iter().any(|item| key(item) == incoming_key) {
        return;
    }
    items.push(incoming);
}

/// Additive writing merge. Existing local rows win conflicts; imported rows
/// only fill gaps. Browser site rules do not exist as a persisted writing
/// setting in this version, so there is nothing additional to merge here.
pub(crate) fn merge_writing_settings(
    existing: &WritingSettings,
    imported: &WritingSettings,
) -> WritingSettings {
    let mut merged = existing.clone();

    let mut packs: HashSet<String> = merged.enabled_dictionary_packs.iter().cloned().collect();
    for pack in &imported.enabled_dictionary_packs {
        if packs.insert(pack.clone()) {
            merged.enabled_dictionary_packs.push(pack.clone());
        }
    }

    for word in imported.custom_words.iter().cloned() {
        upsert_custom_word(&mut merged.custom_words, word);
    }
    for replacement in imported.replacements.iter().cloned() {
        push_missing(&mut merged.replacements, replacement, |rule| {
            rule.from.clone()
        });
    }
    for snippet in imported.snippets.iter().cloned() {
        push_missing(&mut merged.snippets, snippet, |snippet| {
            snippet.trigger.clone()
        });
    }
    for rule in imported.app_formatting_rules.iter().cloned() {
        push_missing(&mut merged.app_formatting_rules, rule, |rule| {
            normalized_key(&rule.app_name)
        });
    }

    merged.sanitize()
}

fn portable_changed_keys() -> Vec<String> {
    PORTABLE_SETTING_KEYS
        .iter()
        .map(|key| (*key).to_string())
        .collect()
}

async fn save_imported_enhancement_preset(
    app: tauri::AppHandle,
    preset: Option<&str>,
) -> Result<(), String> {
    let Some(preset) = preset.and_then(canonical_enhancement_preset) else {
        return Ok(());
    };
    crate::commands::ai::update_enhancement_options(crate::ai::EnhancementOptions { preset }, app)
        .await
}

fn import_recording_keys(
    saved: &crate::trigger::policy::RecordingKeys,
    portable: &PortableSettings,
) -> crate::trigger::policy::RecordingKeys {
    crate::trigger::policy::RecordingKeys {
        hotkey: portable.hotkey.clone(),
        recording_mode: portable.recording_mode.clone(),
        use_different_ptt_key: portable.use_different_ptt_key,
        ptt_hotkey: portable.ptt_hotkey.clone(),
        ..saved.clone()
    }
}

/// Atomically writes the Replace settings payload for the headless CLI. The
/// recording-key writer owns validation, staging, rollback and the single store
/// commit; no hotkey is registered because there is no desktop trigger engine.
pub(crate) async fn apply_replace_headless<R: Runtime>(
    app: &tauri::AppHandle<R>,
    portable: &PortableSettings,
    enhancement_preset: Option<&str>,
) -> Result<(), String> {
    let store = app.store("settings").map_err(|error| error.to_string())?;
    let current = settings::settings_store::snapshot(app, &store);
    let imported = replacement_settings(&current, portable);
    let keys = portable_changed_keys();
    let patch = settings::settings_patch::SettingsPatch::from_settings(&imported, Some(&keys));
    let preset = enhancement_preset.and_then(canonical_enhancement_preset);
    let portable = portable.clone();

    crate::trigger::policy::write_recording_keys_with_changes(
        app,
        move |saved| Ok(import_recording_keys(saved, &portable)),
        move |store| {
            let context = settings::settings_patch::PatchWriteContext {
                builtin_polish_at_start: None,
                builtin_polish_changed: false,
                stored_update_channel: store
                    .get("update_channel")
                    .and_then(|value| value.as_str().map(str::to_owned)),
                stored_update_channel_explicit: store
                    .get(crate::commands::updater::UPDATE_CHANNEL_EXPLICIT_KEY)
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false),
                update_channel_explicit: true,
                drop_legacy_sharing_password: false,
                migrate_legacy_keys: false,
            };
            let mut changes = patch.store_changes(store, &imported, &context);
            if let Some(preset) = preset {
                changes.push(("enhancement_options", Some(json!({ "preset": preset }))));
            }
            changes
        },
        settings::SETTINGS_NOT_SAVED,
    )?;
    Ok(())
}

async fn import_parsed_desktop(
    app: tauri::AppHandle,
    parsed: &ParsedProfile,
    mode: ImportMode,
) -> Result<ProfileImportResult, String> {
    let current = settings::get_settings(app.clone()).await?;
    let writing = match mode {
        ImportMode::Replace => {
            let replacement = replacement_settings(&current, &parsed.bundle.settings);
            settings::save_settings_for_profile_import(
                app.clone(),
                replacement,
                Some(true),
                Some(portable_changed_keys()),
            )
            .await?;
            parsed.bundle.writing.clone()
        }
        ImportMode::Merge => {
            let existing = writing::load_writing_settings(&app)?;
            merge_writing_settings(&existing, &parsed.bundle.writing)
        }
    };
    writing::save_writing_settings(&app, &writing)?;
    if mode == ImportMode::Replace {
        save_imported_enhancement_preset(app.clone(), parsed.bundle.enhancement_preset.as_deref())
            .await?;
    }
    // Writing settings feed the next recording's formatter and engine vocabulary.
    crate::commands::audio::invalidate_recording_config_cache(&app).await;
    Ok(import_result(parsed, &current, &writing, mode))
}

pub(crate) async fn import_profile_desktop(
    app: tauri::AppHandle,
    raw_json: &str,
    mode: ImportMode,
) -> Result<ProfileImportResult, String> {
    let parsed = parse_profile(raw_json)?;
    import_parsed_desktop(app, &parsed, mode).await
}

pub(crate) async fn import_profile_headless<R: Runtime>(
    app: &tauri::AppHandle<R>,
    raw_json: &str,
    mode: ImportMode,
) -> Result<ProfileImportResult, String> {
    let parsed = parse_profile(raw_json)?;
    let current = settings_snapshot(app)?;
    let writing = match mode {
        ImportMode::Replace => {
            apply_replace_headless(
                app,
                &parsed.bundle.settings,
                parsed.bundle.enhancement_preset.as_deref(),
            )
            .await?;
            parsed.bundle.writing.clone()
        }
        ImportMode::Merge => {
            let existing = writing::load_writing_settings(app)?;
            merge_writing_settings(&existing, &parsed.bundle.writing)
        }
    };
    writing::save_writing_settings(app, &writing)?;
    Ok(import_result(&parsed, &current, &writing, mode))
}

pub(crate) fn read_profile_file(path: &Path) -> Result<String, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|_| "The selected profile could not be read.".to_string())?;
    if metadata.len() > MAX_PROFILE_BYTES as u64 {
        return Err("This profile is too large. Voicetypr profiles may be at most 2 MiB.".into());
    }
    std::fs::read_to_string(path).map_err(|_| "The selected profile could not be read.".to_string())
}

pub(crate) fn write_profile_file(path: &Path, contents: &str) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Choose where to save the profile.".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|_| "The profile could not be saved.".to_string())?;
    file.write_all(contents.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|_| "The profile could not be saved.".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "The profile could not be saved.".to_string())?;
    }
    Ok(())
}
