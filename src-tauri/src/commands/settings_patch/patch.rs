use super::super::Settings;
use crate::whisper::languages::validate_language;
use serde_json::Value;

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
    gemini_native_cleanup: bool,
    openai_realtime_streaming: bool,
    gemini_live_streaming: bool,
    local_only_mode: bool,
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
