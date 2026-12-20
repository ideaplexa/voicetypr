//! Typed partial settings edits.
//!
//! The Tauri command payload is still a whole [`Settings`] object for compatibility,
//! but these patches are the write-side contract: only fields present in the patch
//! produce store operations. Dependent legacy keys ride with the field that owns
//! them; unrelated keys in the same store are never staged.

use super::{
    normalize_final_text_language, normalize_island_start_details, normalize_settings_mode,
    normalize_spoken_languages, normalize_stored_transcription_acceleration,
    normalize_transcription_mode, normalize_transcription_task, resolve_pill_indicator_style,
    task_uses_translate_to_english, update_channel_to_persist, Settings,
};
use crate::commands::recording_runtime::RecordingRuntime;
use crate::commands::updater::{UpdateChannel, UPDATE_CHANNEL_EXPLICIT_KEY};
use crate::whisper::languages::validate_language;
use serde_json::Value;
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::{Store, StoreExt};

pub(crate) type StoreChange = (&'static str, Option<Value>);

macro_rules! settings_patch_fields {
    ($($field:ident: $ty:ty),* $(,)?) => {
        /// The persistable settings fields one action intentionally changed.
        /// `None` means "not part of this action"; for optional settings the
        /// outer `Option` is the presence marker and the inner one is the value.
        #[derive(Clone, Debug, Default)]
        pub(crate) struct SettingsPatch {
            $(pub(crate) $field: Option<$ty>,)*
        }

        impl SettingsPatch {
            /// Projects a compatibility whole-object payload onto the fields the
            /// caller says it changed. `None` is the legacy full-save contract.
            pub(crate) fn from_settings(
                settings: &Settings,
                changed_keys: Option<&[String]>,
            ) -> Self {
                let include = |key: &str| {
                    changed_keys.is_none_or(|keys| keys.iter().any(|changed| changed == key))
                };
                let mut patch = Self::default();
                $(
                    if include(stringify!($field)) {
                        patch.$field = Some(settings.$field.clone());
                    }
                )*
                patch
            }

            /// Overlays this patch on a fresh settings snapshot.
            pub(crate) fn apply_to(&self, settings: &mut Settings) {
                $(
                    if let Some(value) = &self.$field {
                        settings.$field = value.clone();
                    }
                )*
            }

            #[cfg(test)]
            pub(crate) fn present_fields(&self) -> Vec<&'static str> {
                let mut present = Vec::new();
                $(
                    if self.$field.is_some() {
                        present.push(stringify!($field));
                    }
                )*
                present
            }
        }
    };
}

settings_patch_fields! {
    hotkey: String,
    current_model: String,
    current_model_engine: String,
    speech_language: String,
    spoken_languages: Vec<String>,
    transcription_task: String,
    final_text_language: String,
    theme: String,
    polish_keep_words: bool,
    learned_tone_enabled: bool,
    polish_context_enabled: bool,
    builtin_polish_enabled: Option<bool>,
    labs_local_polish_enabled: Option<bool>,
    settings_mode: String,
    transcription_cleanup_days: Option<u32>,
    pill_position: Option<(f64, f64)>,
    launch_at_startup: bool,
    onboarding_completed: bool,
    check_updates_automatically: bool,
    selected_microphone: Option<String>,
    starting_polish_style: Option<String>,
    recording_mode: String,
    use_different_ptt_key: bool,
    ptt_hotkey: Option<String>,
    keep_transcription_in_clipboard: bool,
    play_sound_on_recording: bool,
    play_sound_on_transcription_complete: bool,
    play_sound_on_paste_success: bool,
    pill_indicator_mode: String,
    pill_indicator_style: String,
    island_start_details: String,
    island_live_words: bool,
    pill_indicator_position: String,
    pill_indicator_offset: u32,
    pause_media_during_recording: bool,
    allow_cli_dictation: bool,
    allow_agent_audio_access: bool,
    auto_router_v2_reroute_enabled: bool,
    auto_paste_transcription: bool,
    sharing_port: Option<u16>,
    save_recordings: bool,
    save_failed_recordings: bool,
    recording_retention_days: Option<u32>,
    transcription_acceleration: String,
    whisper_speed_mode: bool,
    transcription_mode: String,
    transcript_paragraphs: bool,
    transcript_remove_fillers: bool,
    update_channel: String,
}

impl SettingsPatch {
    /// The only fields a guarded engine/language decision may persist.
    pub(crate) fn model_and_language(decided: &Settings) -> Self {
        Self {
            current_model: Some(decided.current_model.clone()),
            current_model_engine: Some(decided.current_model_engine.clone()),
            speech_language: Some(decided.speech_language.clone()),
            ..Self::default()
        }
    }

    pub(crate) fn microphone(device: Option<String>) -> Self {
        Self {
            selected_microphone: Some(device),
            ..Self::default()
        }
    }

    pub(crate) fn language(language: &str) -> Self {
        Self {
            speech_language: Some(validate_language(Some(language)).to_string()),
            ..Self::default()
        }
    }
}

/// Store state needed to expand a typed patch into exactly the same normalized
/// keys and migration companions the whole-object writer used to stage.
pub(crate) struct PatchWriteContext {
    pub(crate) builtin_polish_at_start: Option<Value>,
    pub(crate) builtin_polish_changed: bool,
    pub(crate) stored_update_channel: Option<String>,
    pub(crate) stored_update_channel_explicit: bool,
    pub(crate) update_channel_explicit: bool,
    pub(crate) drop_legacy_sharing_password: bool,
    pub(crate) migrate_legacy_keys: bool,
}

impl PatchWriteContext {
    pub(crate) fn quick() -> Self {
        Self {
            builtin_polish_at_start: None,
            builtin_polish_changed: false,
            stored_update_channel: None,
            stored_update_channel_explicit: false,
            update_channel_explicit: false,
            drop_legacy_sharing_password: false,
            migrate_legacy_keys: false,
        }
    }
}

fn push(changes: &mut Vec<StoreChange>, key: &'static str, value: Option<Value>) {
    if let Some((_, existing)) = changes
        .iter_mut()
        .find(|(existing_key, _)| *existing_key == key)
    {
        *existing = value;
    } else {
        changes.push((key, value));
    }
}

fn set(changes: &mut Vec<StoreChange>, key: &'static str, value: impl Into<Value>) {
    push(changes, key, Some(value.into()));
}

fn delete(changes: &mut Vec<StoreChange>, key: &'static str) {
    push(changes, key, None);
}

#[cfg(test)]
pub(crate) fn apply_store_changes<R: tauri::Runtime>(
    store: &Store<R>,
    changes: impl IntoIterator<Item = StoreChange>,
) {
    for (key, value) in changes {
        match value {
            Some(value) => store.set(key, value),
            None => {
                store.delete(key);
            }
        }
    }
}

impl SettingsPatch {
    /// Expands the patch to normalized store operations. `settings` must be a
    /// fresh snapshot with this patch already applied, so dependent
    /// normalizations see the same effective state the save will leave behind.
    pub(crate) fn store_changes<R: tauri::Runtime>(
        &self,
        store: &Store<R>,
        settings: &Settings,
        context: &PatchWriteContext,
    ) -> Vec<StoreChange> {
        let mut changes = Vec::new();
        let validated_speech_language = validate_language(Some(&settings.speech_language));
        let normalized_transcription_task =
            normalize_transcription_task(Some(&settings.transcription_task), false);
        let normalized_final_text_language = normalize_final_text_language(
            Some(&settings.final_text_language),
            &normalized_transcription_task,
        );

        if self.current_model.is_some() {
            set(
                &mut changes,
                "current_model",
                settings.current_model.clone(),
            );
        }
        if self.current_model_engine.is_some() {
            set(
                &mut changes,
                "current_model_engine",
                settings.current_model_engine.clone(),
            );
        }

        if self.speech_language.is_some() {
            set(&mut changes, "speech_language", validated_speech_language);
            // Keep legacy keys in sync during migration.
            set(&mut changes, "language", validated_speech_language);
        }
        if (self.speech_language.is_some() || self.spoken_languages.is_some())
            && !settings.spoken_languages.is_empty()
        {
            set(
                &mut changes,
                "spoken_languages",
                normalize_spoken_languages(
                    settings.spoken_languages.clone(),
                    validated_speech_language,
                ),
            );
        }

        if self.transcription_task.is_some() {
            set(
                &mut changes,
                "transcription_task",
                normalized_transcription_task.clone(),
            );
            set(
                &mut changes,
                "translate_to_english",
                task_uses_translate_to_english(&normalized_transcription_task),
            );
        }
        if self.transcription_task.is_some() || self.final_text_language.is_some() {
            set(
                &mut changes,
                "final_text_language",
                normalized_final_text_language,
            );
        }

        if self.theme.is_some() {
            set(&mut changes, "theme", settings.theme.clone());
        }
        if self.settings_mode.is_some() {
            set(
                &mut changes,
                "settings_mode",
                normalize_settings_mode(Some(&settings.settings_mode)),
            );
        }
        if self.transcription_cleanup_days.is_some() {
            set(
                &mut changes,
                "transcription_cleanup_days",
                serde_json::json!(settings.transcription_cleanup_days),
            );
        }
        if self.launch_at_startup.is_some() {
            set(
                &mut changes,
                "launch_at_startup",
                settings.launch_at_startup,
            );
        }
        if self.onboarding_completed.is_some() {
            set(
                &mut changes,
                "onboarding_completed",
                settings.onboarding_completed,
            );
        }
        if self.check_updates_automatically.is_some() {
            set(
                &mut changes,
                "check_updates_automatically",
                settings.check_updates_automatically,
            );
        }
        if self.selected_microphone.is_some() {
            set(
                &mut changes,
                "selected_microphone",
                serde_json::json!(settings.selected_microphone),
            );
        }
        if self.starting_polish_style.is_some() {
            match crate::ai::starting_style::normalize(settings.starting_polish_style.as_deref()) {
                Some(style) => set(&mut changes, crate::ai::starting_style::KEY, style),
                None => delete(&mut changes, crate::ai::starting_style::KEY),
            }
        }

        if self.keep_transcription_in_clipboard.is_some() {
            set(
                &mut changes,
                "keep_transcription_in_clipboard",
                settings.keep_transcription_in_clipboard,
            );
        }
        if self.play_sound_on_recording.is_some() {
            set(
                &mut changes,
                "play_sound_on_recording",
                settings.play_sound_on_recording,
            );
        }
        if self.play_sound_on_transcription_complete.is_some() {
            set(
                &mut changes,
                "play_sound_on_transcription_complete",
                settings.play_sound_on_transcription_complete,
            );
        }
        if self.play_sound_on_paste_success.is_some() {
            set(
                &mut changes,
                "play_sound_on_paste_success",
                settings.play_sound_on_paste_success,
            );
        }
        if self.pill_indicator_mode.is_some() {
            set(
                &mut changes,
                "pill_indicator_mode",
                settings.pill_indicator_mode.clone(),
            );
        }
        if self.island_start_details.is_some() {
            set(
                &mut changes,
                "island_start_details",
                normalize_island_start_details(&settings.island_start_details),
            );
        }
        if self.island_live_words.is_some() {
            set(
                &mut changes,
                "island_live_words",
                settings.island_live_words,
            );
        }
        if self.pill_indicator_style.is_some() {
            set(
                &mut changes,
                "pill_indicator_style",
                resolve_pill_indicator_style(Some(settings.pill_indicator_style.clone())),
            );
        }
        if self.pill_indicator_position.is_some() {
            set(
                &mut changes,
                "pill_indicator_position",
                settings.pill_indicator_position.clone(),
            );
        }
        if self.pill_indicator_offset.is_some() {
            set(
                &mut changes,
                "pill_indicator_offset",
                settings
                    .pill_indicator_offset
                    .clamp(super::MIN_INDICATOR_OFFSET, super::MAX_INDICATOR_OFFSET),
            );
        }
        if self.pause_media_during_recording.is_some() {
            set(
                &mut changes,
                "pause_media_during_recording",
                settings.pause_media_during_recording,
            );
        }
        if self.allow_agent_audio_access.is_some() {
            set(
                &mut changes,
                "allow_agent_audio_access",
                settings.allow_agent_audio_access,
            );
        }
        if self.allow_cli_dictation.is_some() {
            set(
                &mut changes,
                "allow_cli_dictation",
                settings.allow_cli_dictation,
            );
        }
        if self.auto_router_v2_reroute_enabled.is_some() {
            set(
                &mut changes,
                "auto_router_v2_reroute_enabled",
                settings.auto_router_v2_reroute_enabled,
            );
        }
        if self.auto_paste_transcription.is_some() {
            set(
                &mut changes,
                "auto_paste_transcription",
                settings.auto_paste_transcription,
            );
        }
        if self.transcription_acceleration.is_some() {
            set(
                &mut changes,
                "transcription_acceleration",
                normalize_stored_transcription_acceleration(Some(
                    &settings.transcription_acceleration,
                )),
            );
        }
        if self.polish_keep_words.is_some() {
            set(
                &mut changes,
                "polish_keep_words",
                settings.polish_keep_words,
            );
        }
        if self.learned_tone_enabled.is_some() {
            set(
                &mut changes,
                crate::writing::tone::SETTING,
                settings.learned_tone_enabled,
            );
        }
        if self.polish_context_enabled.is_some() {
            set(
                &mut changes,
                "polish_context_enabled",
                settings.polish_context_enabled,
            );
        }
        if let Some(enabled) = self.builtin_polish_enabled.flatten() {
            if !enabled
                || (context.builtin_polish_changed
                    && store.get(crate::ai::builtin::SETTING_KEY)
                        == context.builtin_polish_at_start)
            {
                set(&mut changes, crate::ai::builtin::SETTING_KEY, enabled);
            }
        }
        if let Some(enabled) = self.labs_local_polish_enabled.flatten() {
            set(&mut changes, crate::local_polish::labs::FLAG, enabled);
        }
        if self.whisper_speed_mode.is_some() {
            set(
                &mut changes,
                "whisper_speed_mode",
                settings.whisper_speed_mode,
            );
        }
        if self.transcription_mode.is_some() {
            set(
                &mut changes,
                "transcription_mode",
                normalize_transcription_mode(Some(&settings.transcription_mode)),
            );
        }
        if self.transcript_paragraphs.is_some() {
            set(
                &mut changes,
                "transcript_paragraphs",
                settings.transcript_paragraphs,
            );
        }
        if self.transcript_remove_fillers.is_some() {
            set(
                &mut changes,
                "transcript_remove_fillers",
                settings.transcript_remove_fillers,
            );
        }

        if self.update_channel.is_some() {
            let requested = UpdateChannel::from_stored(Some(&settings.update_channel));
            match update_channel_to_persist(
                context.stored_update_channel.as_deref(),
                context.stored_update_channel_explicit,
                context.update_channel_explicit,
                requested,
            ) {
                Some(channel) => {
                    set(&mut changes, "update_channel", channel.as_str());
                    set(&mut changes, UPDATE_CHANNEL_EXPLICIT_KEY, true);
                }
                None => {
                    delete(&mut changes, "update_channel");
                    delete(&mut changes, UPDATE_CHANNEL_EXPLICIT_KEY);
                }
            }
        } else if context.migrate_legacy_keys && !context.stored_update_channel_explicit {
            match context.stored_update_channel.as_deref() {
                // Unmarked beta could only have come from a user choice, so the
                // first save after the explicit-choice key existed preserves it
                // and marks it explicit.
                Some("beta") => {
                    set(&mut changes, "update_channel", UpdateChannel::Beta.as_str());
                    set(&mut changes, UPDATE_CHANNEL_EXPLICIT_KEY, true);
                }
                // Unmarked stable/invalid values were written by every legacy
                // save and are not authoritative; remove them so the installed
                // build's channel applies.
                Some(_) => {
                    delete(&mut changes, "update_channel");
                    delete(&mut changes, UPDATE_CHANNEL_EXPLICIT_KEY);
                }
                None => {}
            }
        }

        if let Some(port) = self.sharing_port.flatten() {
            set(&mut changes, "sharing_port", port);
        }

        let recording_migration_pending =
            context.migrate_legacy_keys && super::recording_settings::needs_migration(store);
        if self.save_recordings.is_some()
            || self.save_failed_recordings.is_some()
            || recording_migration_pending
        {
            set(&mut changes, "save_recordings", settings.save_recordings);
            set(
                &mut changes,
                "save_failed_recordings",
                settings.save_failed_recordings,
            );
            set(&mut changes, super::recording_settings::MIGRATED, true);
        }
        if self.recording_retention_days.is_some() {
            set(
                &mut changes,
                "recording_retention_days",
                super::recording_retention_days_to_value(settings.recording_retention_days),
            );
        }

        if let Some((x, y)) = self.pill_position.flatten() {
            set(&mut changes, "pill_position", serde_json::json!([x, y]));
        }

        // Recording keys (`hotkey`, `recording_mode`, `use_different_ptt_key`
        // and `ptt_hotkey`) deliberately produce no operations here. They are
        // validated and staged by trigger::policy in the same transaction.

        if context.migrate_legacy_keys {
            // Renamed keys migrate only through their owning setting. Once the
            // new key exists the legacy row is just deleted; when it does not,
            // the freshly read effective value is written first.
            if store.has("play_sound_on_recording_end") {
                if self.play_sound_on_transcription_complete.is_none()
                    && !store.has("play_sound_on_transcription_complete")
                {
                    set(
                        &mut changes,
                        "play_sound_on_transcription_complete",
                        settings.play_sound_on_transcription_complete,
                    );
                }
                delete(&mut changes, "play_sound_on_recording_end");
            }
            if store.has("show_pill_indicator") {
                if self.pill_indicator_mode.is_none() && !store.has("pill_indicator_mode") {
                    set(
                        &mut changes,
                        "pill_indicator_mode",
                        settings.pill_indicator_mode.clone(),
                    );
                }
                delete(&mut changes, "show_pill_indicator");
            }
            if store.has("island_start_details_shown") {
                delete(&mut changes, "island_start_details_shown");
            }
            if context.drop_legacy_sharing_password && store.has("sharing_password") {
                delete(&mut changes, "sharing_password");
            }
        }

        changes
    }
}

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
    let _guard = super::SETTINGS_SAVE_LOCK.lock().await;
    let store = app
        .store("settings")
        .map_err(|_| super::SETTINGS_NOT_SAVED)?;
    let previous_language = store
        .get("speech_language")
        .or_else(|| store.get("language"))
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| Settings::default().speech_language);
    let before = Settings {
        speech_language: previous_language.clone(),
        spoken_languages: super::settings_store::spoken_languages(&store, &previous_language),
        selected_microphone: store
            .get("selected_microphone")
            .and_then(|value| value.as_str().map(str::to_owned)),
        ..Settings::default()
    };
    let mut after = before.clone();
    patch.apply_to(&mut after);
    let changes = patch.store_changes(&store, &after, &PatchWriteContext::quick());
    crate::trigger::policy::with_recording_keys_lock(|| store.save_changes(changes))
        .map_err(|_| super::SETTINGS_NOT_SAVED)?;

    crate::commands::audio::invalidate_recording_config_cache(app).await;
    if let Some(native) = R::native(app) {
        after_commit(native, &before, &after);
        crate::menu::runtime::refresh(native);
    }
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trigger::policy::{
        write_recording_keys_with_changes, BEFORE_COMMIT_SAVE, FAILING_COMMIT_SAVES,
    };
    use serde_json::json;
    use tauri_plugin_store::StoreExt;

    fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.path().to_str().unwrap().into();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        (app, root)
    }

    fn context(
        builtin_polish_at_start: Option<Value>,
        builtin_polish_changed: bool,
    ) -> PatchWriteContext {
        PatchWriteContext {
            builtin_polish_at_start,
            builtin_polish_changed,
            stored_update_channel: None,
            stored_update_channel_explicit: false,
            update_channel_explicit: false,
            drop_legacy_sharing_password: false,
            migrate_legacy_keys: true,
        }
    }

    fn operation<'a>(changes: &'a [StoreChange], key: &str) -> Option<&'a Option<Value>> {
        changes
            .iter()
            .find(|(change_key, _)| *change_key == key)
            .map(|(_, value)| value)
    }

    #[test]
    fn a_full_patch_covers_every_bulk_settings_field() {
        let settings = Settings::default();
        let patch = SettingsPatch::from_settings(&settings, None);
        let present: std::collections::HashSet<_> = patch.present_fields().into_iter().collect();
        let serialized = serde_json::to_value(&settings).unwrap();
        for key in serialized.as_object().unwrap().keys() {
            if matches!(
                key.as_str(),
                "labs_own_parakeet_v3"
                    | "labs_own_nano_metal"
                    | "labs_parakeet_vocabulary_bias"
                    | "telemetry_enabled"
                    | "sharing_password"
                    | "first_week"
            ) {
                assert!(
                    !present.contains(key.as_str()),
                    "{key} must stay special-owned"
                );
            } else {
                assert!(
                    present.contains(key.as_str()),
                    "{key} missing from SettingsPatch"
                );
            }
        }
    }

    #[test]
    fn auto_router_v2_reroute_defaults_off_and_persists() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        assert!(!Settings::default().auto_router_v2_reroute_enabled);
        assert!(
            !crate::settings_store::snapshot(app.handle(), &store).auto_router_v2_reroute_enabled
        );

        let enabled = Settings {
            auto_router_v2_reroute_enabled: true,
            ..Settings::default()
        };
        let keys = vec!["auto_router_v2_reroute_enabled".to_string()];
        let patch = SettingsPatch::from_settings(&enabled, Some(&keys));
        let mut effective = Settings::default();
        patch.apply_to(&mut effective);
        let changes = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert_eq!(
            operation(&changes, "auto_router_v2_reroute_enabled"),
            Some(&Some(json!(true)))
        );
        super::apply_store_changes(&store, changes);
        store.save().unwrap();
        assert!(
            crate::settings_store::snapshot(app.handle(), &store).auto_router_v2_reroute_enabled
        );
        let disk: Value =
            serde_json::from_slice(&std::fs::read(root.path().join("settings")).unwrap()).unwrap();
        assert_eq!(disk["auto_router_v2_reroute_enabled"], json!(true));
    }

    #[test]
    fn a_targeted_patch_ignores_stale_unrelated_payload_fields() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("island_live_words", json!(false));
        store.set("writing_settings", json!({ "tone": "careful" }));
        store.set("labs_own_nano_metal", json!(true));

        let stale = Settings {
            theme: "dark".into(),
            island_live_words: true,
            builtin_polish_enabled: Some(false),
            ..Settings::default()
        };
        let keys = vec!["theme".to_string()];
        let patch = SettingsPatch::from_settings(&stale, Some(&keys));
        assert_eq!(patch.theme, Some("dark".into()));
        assert!(patch.island_live_words.is_none());
        assert!(patch.builtin_polish_enabled.is_none());

        let mut effective = Settings {
            island_live_words: false,
            ..Settings::default()
        };
        patch.apply_to(&mut effective);
        let changes = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert_eq!(changes.len(), 1);
        assert_eq!(operation(&changes, "theme"), Some(&Some(json!("dark"))));
        assert!(operation(&changes, "island_live_words").is_none());
        assert!(operation(&changes, "writing_settings").is_none());
        assert!(operation(&changes, "labs_own_nano_metal").is_none());
        assert_eq!(
            store.get("writing_settings"),
            Some(json!({ "tone": "careful" }))
        );
    }

    #[test]
    fn a_quick_language_edit_does_not_create_an_empty_spoken_language_list() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let patch = SettingsPatch::language("de");
        let mut effective = Settings::default();
        patch.apply_to(&mut effective);

        let changes = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert_eq!(
            operation(&changes, "speech_language"),
            Some(&Some(json!("de")))
        );
        assert_eq!(operation(&changes, "language"), Some(&Some(json!("de"))));
        assert!(operation(&changes, "spoken_languages").is_none());
    }

    #[test]
    fn a_failed_patch_write_rolls_back_only_the_keys_it_owns() {
        let (app, root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("theme", json!("light"));
        store.set("show_pill_indicator", json!(true));
        store.set("labs_own_parakeet_v3", json!(true));
        store.set("labs_own_nano_metal", json!(true));
        store.set("labs_parakeet_vocabulary_bias", json!(true));
        store.save().unwrap();

        let foreign = app.handle().clone();
        BEFORE_COMMIT_SAVE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let store = foreign.store("settings").unwrap();
                store.set("writing_settings", json!({ "tone": "careful" }));
                store.set("island_live_words", json!(false));
                store.set("labs_own_parakeet_v3", json!(false));
                store.set("labs_own_nano_metal", json!(false));
                store.set("labs_parakeet_vocabulary_bias", json!(false));
                store.save().unwrap();
                FAILING_COMMIT_SAVES.with(|left| left.set(1));
            }))
        });

        let stale = Settings {
            theme: "dark".into(),
            island_live_words: true,
            ..Settings::default()
        };
        let keys = vec!["theme".to_string()];
        let patch = SettingsPatch::from_settings(&stale, Some(&keys));
        let mut effective = Settings::default();
        patch.apply_to(&mut effective);
        let changes = patch.store_changes(&store, &effective, &context(None, false));
        let result = write_recording_keys_with_changes(
            app.handle(),
            |saved| Ok(saved.clone()),
            |_| changes,
            "not saved",
        );
        let _ = BEFORE_COMMIT_SAVE.with(|hook| hook.borrow_mut().take());
        FAILING_COMMIT_SAVES.with(|left| left.set(0));

        assert_eq!(result.unwrap_err(), "not saved");
        assert_eq!(store.get("theme"), Some(json!("light")));
        assert_eq!(
            store.get("writing_settings"),
            Some(json!({ "tone": "careful" }))
        );
        assert_eq!(store.get("island_live_words"), Some(json!(false)));
        assert_eq!(store.get("labs_own_parakeet_v3"), Some(json!(false)));
        assert_eq!(store.get("labs_own_nano_metal"), Some(json!(false)));
        assert_eq!(
            store.get("labs_parakeet_vocabulary_bias"),
            Some(json!(false))
        );
        assert_eq!(store.get("show_pill_indicator"), Some(json!(true)));
        assert!(store.get("pill_indicator_mode").is_none());

        let on_disk: Value =
            serde_json::from_slice(&std::fs::read(root.path().join("settings")).unwrap()).unwrap();
        assert_eq!(on_disk["theme"], json!("light"));
        assert_eq!(on_disk["writing_settings"], json!({ "tone": "careful" }));
        assert_eq!(on_disk["island_live_words"], json!(false));
        assert_eq!(on_disk["labs_own_parakeet_v3"], json!(false));
        assert_eq!(on_disk["labs_own_nano_metal"], json!(false));
        assert_eq!(on_disk["labs_parakeet_vocabulary_bias"], json!(false));
        assert_eq!(on_disk["show_pill_indicator"], json!(true));
        assert!(on_disk.get("pill_indicator_mode").is_none());
    }

    #[test]
    fn polish_off_is_always_written_and_a_stale_enable_is_rejected() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set(crate::ai::builtin::SETTING_KEY, json!(false));
        let key = crate::ai::builtin::SETTING_KEY;

        let off = SettingsPatch {
            builtin_polish_enabled: Some(Some(false)),
            ..SettingsPatch::default()
        };
        let mut effective = Settings::default();
        off.apply_to(&mut effective);
        let changes = off.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert_eq!(operation(&changes, key), Some(&Some(json!(false))));

        // An older whole-object payload that merely contains `true` is not
        // authoritative when its changed keys do not include Polish.
        let stale = Settings {
            builtin_polish_enabled: Some(true),
            theme: "dark".into(),
            ..Settings::default()
        };
        let keys = vec!["theme".to_string()];
        let older = SettingsPatch::from_settings(&stale, Some(&keys));
        let mut effective = Settings::default();
        older.apply_to(&mut effective);
        let changes = older.store_changes(&store, &effective, &context(Some(json!(false)), false));
        assert!(operation(&changes, key).is_none());

        // Even the action that enabled Polish must not win if an off write
        // landed after that action captured the store state.
        let keys = vec!["builtin_polish_enabled".to_string()];
        let enable = SettingsPatch::from_settings(&stale, Some(&keys));
        let mut effective = Settings::default();
        enable.apply_to(&mut effective);
        let changes = enable.store_changes(&store, &effective, &context(Some(json!(true)), true));
        assert!(operation(&changes, key).is_none());
    }

    #[test]
    fn legacy_update_channels_still_migrate_with_an_unrelated_patch() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let patch = SettingsPatch {
            theme: Some("dark".into()),
            ..SettingsPatch::default()
        };
        let mut effective = Settings::default();
        patch.apply_to(&mut effective);

        for stored in ["stable", "beta", "unexpected"] {
            let mut write_context = context(None, false);
            write_context.stored_update_channel = Some(stored.into());
            let changes = patch.store_changes(&store, &effective, &write_context);
            if stored == "beta" {
                assert_eq!(
                    operation(&changes, "update_channel"),
                    Some(&Some(json!("beta")))
                );
                assert_eq!(
                    operation(&changes, UPDATE_CHANNEL_EXPLICIT_KEY),
                    Some(&Some(json!(true)))
                );
            } else {
                assert_eq!(operation(&changes, "update_channel"), Some(&None));
                assert_eq!(
                    operation(&changes, UPDATE_CHANNEL_EXPLICIT_KEY),
                    Some(&None)
                );
            }
        }
    }

    #[test]
    fn recording_persistence_migration_rides_with_an_unrelated_generic_patch() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        let patch = SettingsPatch {
            theme: Some("dark".into()),
            ..SettingsPatch::default()
        };
        let mut effective = Settings {
            save_recordings: true,
            save_failed_recordings: false,
            ..Settings::default()
        };
        patch.apply_to(&mut effective);

        let changes = patch.store_changes(&store, &effective, &context(None, false));
        assert_eq!(
            operation(&changes, "save_recordings"),
            Some(&Some(json!(true)))
        );
        assert_eq!(
            operation(&changes, "save_failed_recordings"),
            Some(&Some(json!(false)))
        );
        assert_eq!(
            operation(&changes, super::super::recording_settings::MIGRATED),
            Some(&Some(json!(true)))
        );

        let quick = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert!(operation(&quick, "save_recordings").is_none());
        assert!(operation(&quick, "save_failed_recordings").is_none());
        assert!(operation(&quick, super::super::recording_settings::MIGRATED).is_none());
    }

    #[test]
    fn renamed_key_migration_rides_with_a_patch_without_touching_unrelated_keys() {
        let (app, _root) = mock_app();
        let store = app.store("settings").unwrap();
        store.set("show_pill_indicator", json!(false));
        store.set("writing_settings", json!({ "tone": "careful" }));

        let patch = SettingsPatch {
            theme: Some("dark".into()),
            ..SettingsPatch::default()
        };
        let mut effective = Settings {
            pill_indicator_mode: "when_recording".into(),
            ..Settings::default()
        };
        patch.apply_to(&mut effective);
        let changes = patch.store_changes(&store, &effective, &context(None, false));

        assert_eq!(operation(&changes, "theme"), Some(&Some(json!("dark"))));
        assert_eq!(
            operation(&changes, "pill_indicator_mode"),
            Some(&Some(json!("when_recording")))
        );
        assert_eq!(operation(&changes, "show_pill_indicator"), Some(&None));
        assert!(operation(&changes, "writing_settings").is_none());
    }
}

#[cfg(test)]
#[path = "settings_save_tests.rs"]
mod save_tests;
