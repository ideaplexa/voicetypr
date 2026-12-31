use super::super::recording_settings;
use super::super::{
    normalize_final_text_language, normalize_island_start_details, normalize_settings_mode,
    normalize_spoken_languages, normalize_stored_transcription_acceleration,
    normalize_transcription_mode, normalize_transcription_task, recording_retention_days_to_value,
    resolve_pill_indicator_style, task_uses_translate_to_english, update_channel_to_persist,
    Settings, MAX_INDICATOR_OFFSET, MIN_INDICATOR_OFFSET,
};
use super::patch::{PatchWriteContext, SettingsPatch, StoreChange};
use super::store_ops::{delete, set};
use crate::commands::updater::{UpdateChannel, UPDATE_CHANNEL_EXPLICIT_KEY};
use crate::tinyasr::catalog::speech_code;
use tauri_plugin_store::Store;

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
        let validated_speech_language =
            speech_code(&settings.current_model_engine, &settings.speech_language);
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
                    .clamp(MIN_INDICATOR_OFFSET, MAX_INDICATOR_OFFSET),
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

        if self.gemini_native_cleanup.is_some() {
            set(
                &mut changes,
                "gemini_native_cleanup",
                settings.gemini_native_cleanup,
            );
        }

        if self.openai_realtime_streaming.is_some() {
            set(
                &mut changes,
                "openai_realtime_streaming",
                settings.openai_realtime_streaming,
            );
        }
        if self.gemini_live_streaming.is_some() {
            set(
                &mut changes,
                "gemini_live_streaming",
                settings.gemini_live_streaming,
            );
        }

        if self.local_only_mode.is_some() {
            set(&mut changes, "local_only_mode", settings.local_only_mode);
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
            context.migrate_legacy_keys && recording_settings::needs_migration(store);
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
            set(&mut changes, recording_settings::MIGRATED, true);
        }
        if self.recording_retention_days.is_some() {
            set(
                &mut changes,
                "recording_retention_days",
                recording_retention_days_to_value(settings.recording_retention_days),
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
