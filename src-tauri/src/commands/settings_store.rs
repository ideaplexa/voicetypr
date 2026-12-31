//! Store adapters for settings with distinct persistence rules.
use super::{
    normalize_final_text_language, normalize_island_start_details, normalize_settings_mode,
    normalize_stored_transcription_acceleration, normalize_transcription_mode,
    normalize_transcription_task, recording_retention_days_from_store, recording_settings,
    resolve_pill_indicator_mode, resolve_pill_indicator_style,
    resolve_transcription_complete_sound, Settings, DEFAULT_WHISPER_SPEED_MODE,
    MAX_INDICATOR_OFFSET, MIN_INDICATOR_OFFSET,
};
use crate::commands::first_week::load_first_week;
use crate::commands::updater::{UpdateChannel, UPDATE_CHANNEL_EXPLICIT_KEY};
use crate::remote::settings::RemoteSettings;
use crate::tinyasr::catalog::speech_code;
use serde_json::json;
use tauri::{async_runtime::Mutex as AsyncMutex, AppHandle, Manager};

/// Read only. The save path stages migrations with the patch after validation.
pub(crate) fn snapshot<R: tauri::Runtime>(
    app: &AppHandle<R>,
    store: &tauri_plugin_store::Store<R>,
) -> Settings {
    let legacy_speech_language = store
        .get("language")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| Settings::default().speech_language.clone());
    let legacy_translate_to_english = store
        .get("translate_to_english")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let speech_language = store
        .get("speech_language")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or(legacy_speech_language);
    let stored_transcription_task = store
        .get("transcription_task")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let transcription_task = normalize_transcription_task(
        stored_transcription_task.as_deref(),
        legacy_translate_to_english,
    );
    let stored_final_text_language = store
        .get("final_text_language")
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let final_text_language =
        normalize_final_text_language(stored_final_text_language.as_deref(), &transcription_task);
    let stored_update_channel = store
        .get("update_channel")
        .and_then(|value| value.as_str().map(str::to_owned));
    let stored_update_channel_explicit = store
        .get(UPDATE_CHANNEL_EXPLICIT_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    let settings = Settings {
        polish_keep_words: crate::ai::keep_words::enabled(
            store.get("polish_keep_words").as_ref(),
            false,
        ),
        learned_tone_enabled: store
            .get(crate::writing::tone::SETTING)
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        polish_context_enabled: load_polish_context(store),
        builtin_polish_enabled: store
            .get(crate::ai::builtin::SETTING_KEY)
            .and_then(|value| value.as_bool()),
        labs_local_polish_enabled: store
            .get(crate::local_polish::labs::FLAG)
            .and_then(|value| value.as_bool()),
        labs_own_parakeet_v3: load_own_parakeet_v3(store),
        labs_own_nano_metal: load_own_nano_metal(store),
        labs_parakeet_vocabulary_bias: load_parakeet_vocabulary_bias(store),
        hotkey: store
            .get("hotkey")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().hotkey),
        current_model: store
            .get("current_model")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().current_model),
        current_model_engine: store
            .get("current_model_engine")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().current_model_engine.clone()),
        spoken_languages: spoken_languages(store, &speech_language),
        speech_language,
        transcription_task,
        final_text_language,
        theme: store
            .get("theme")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().theme),
        settings_mode: normalize_settings_mode(
            store
                .get("settings_mode")
                .and_then(|v| v.as_str().map(str::to_owned))
                .as_deref(),
        ),
        transcription_cleanup_days: store
            .get("transcription_cleanup_days")
            .and_then(|v| v.as_u64().map(|n| n as u32)),
        pill_position: store.get("pill_position").and_then(|v| {
            if let Some(arr) = v.as_array() {
                if arr.len() == 2 {
                    let x = arr[0].as_f64()?;
                    let y = arr[1].as_f64()?;
                    Some((x, y))
                } else {
                    None
                }
            } else {
                None
            }
        }),
        launch_at_startup: store
            .get("launch_at_startup")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().launch_at_startup),
        onboarding_completed: store
            .get("onboarding_completed")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().onboarding_completed),
        check_updates_automatically: store
            .get("check_updates_automatically")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().check_updates_automatically),
        selected_microphone: store
            .get("selected_microphone")
            .and_then(|v| v.as_str().map(|s| s.to_string())),
        starting_polish_style: crate::ai::starting_style::normalize(
            store
                .get(crate::ai::starting_style::KEY)
                .as_ref()
                .and_then(|v| v.as_str()),
        ),
        recording_mode: store
            .get("recording_mode")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().recording_mode),
        use_different_ptt_key: store
            .get("use_different_ptt_key")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().use_different_ptt_key),
        ptt_hotkey: store
            .get("ptt_hotkey")
            .and_then(|v| v.as_str().map(|s| s.to_string())),
        keep_transcription_in_clipboard: store
            .get("keep_transcription_in_clipboard")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().keep_transcription_in_clipboard),
        play_sound_on_recording: store
            .get("play_sound_on_recording")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().play_sound_on_recording),
        play_sound_on_transcription_complete: resolve_transcription_complete_sound(
            store
                .get("play_sound_on_transcription_complete")
                .and_then(|v| v.as_bool()),
            store
                .get("play_sound_on_recording_end")
                .and_then(|v| v.as_bool()),
        ),
        play_sound_on_paste_success: store
            .get("play_sound_on_paste_success")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().play_sound_on_paste_success),
        // Migration: check for new pill_indicator_mode first, then fall back to old show_pill_indicator
        pill_indicator_mode: resolve_pill_indicator_mode(
            store
                .get("pill_indicator_mode")
                .and_then(|v| v.as_str().map(|s| s.to_string())),
            store.get("show_pill_indicator").and_then(|v| v.as_bool()),
            Settings::default().pill_indicator_mode,
        ),
        telemetry_enabled: crate::telemetry::migrated_consent(Some(&json!({
            "telemetry_enabled":store.get("telemetry_enabled"),
            "analytics_enabled":store.get("analytics_enabled"),
            "crash_reporting_enabled":store.get("crash_reporting_enabled"),
        }))),
        island_live_words: store
            .get("island_live_words")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        island_start_details: normalize_island_start_details(
            store
                .get("island_start_details")
                .as_ref()
                .and_then(|v| v.as_str())
                .unwrap_or("changed"),
        )
        .to_owned(),
        pill_indicator_style: resolve_pill_indicator_style(
            store
                .get("pill_indicator_style")
                .and_then(|v| v.as_str().map(str::to_owned)),
        ),
        pill_indicator_position: store
            .get("pill_indicator_position")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| Settings::default().pill_indicator_position),
        pill_indicator_offset: store
            .get("pill_indicator_offset")
            .and_then(|v| v.as_u64())
            .map(|v| v.clamp(MIN_INDICATOR_OFFSET as u64, MAX_INDICATOR_OFFSET as u64) as u32)
            .unwrap_or_else(|| Settings::default().pill_indicator_offset),
        pause_media_during_recording: store
            .get("pause_media_during_recording")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().pause_media_during_recording),
        allow_agent_audio_access: store
            .get("allow_agent_audio_access")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        allow_cli_dictation: store
            .get("allow_cli_dictation")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().allow_cli_dictation),
        auto_router_v2_reroute_enabled: store
            .get("auto_router_v2_reroute_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().auto_router_v2_reroute_enabled),
        auto_paste_transcription: store
            .get("auto_paste_transcription")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().auto_paste_transcription),
        sharing_port: app
            .try_state::<AsyncMutex<RemoteSettings>>()
            .and_then(|remote| {
                // A caller can already own this lock. Never wait for it under consent.
                let remote = remote.try_lock().ok()?;
                (remote.route_store == crate::remote::settings::RouteStore::Ready)
                    .then_some(remote.server_config.port)
            })
            .or_else(|| {
                store
                    .get("sharing_port")
                    .and_then(|v| v.as_u64().map(|n| n as u16))
            })
            .or(Settings::default().sharing_port),
        sharing_password: None,
        save_recordings: store
            .get("save_recordings")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().save_recordings),
        save_failed_recordings: recording_settings::snapshot(store),
        recording_retention_days: recording_retention_days_from_store(store),
        transcription_acceleration: normalize_stored_transcription_acceleration(
            store
                .get("transcription_acceleration")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .as_deref(),
        ),
        whisper_speed_mode: store
            .get("whisper_speed_mode")
            .and_then(|v| v.as_bool())
            .unwrap_or(DEFAULT_WHISPER_SPEED_MODE),
        transcription_mode: normalize_transcription_mode(
            store
                .get("transcription_mode")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .as_deref(),
        ),
        transcript_paragraphs: store
            .get("transcript_paragraphs")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().transcript_paragraphs),
        transcript_remove_fillers: store
            .get("transcript_remove_fillers")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| Settings::default().transcript_remove_fillers),
        gemini_native_cleanup: store
            .get("gemini_native_cleanup")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        openai_realtime_streaming: store
            .get("openai_realtime_streaming")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        gemini_live_streaming: store
            .get("gemini_live_streaming")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        local_only_mode: store
            .get("local_only_mode")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        update_channel: UpdateChannel::from_preference(
            stored_update_channel.as_deref(),
            stored_update_channel_explicit,
        )
        .as_str()
        .to_string(),
        first_week: load_first_week(store),
    };
    // The user's choice as saved, even when the current source cannot honour
    // it: menu::languages::resolve says so instead of rewriting it.
    let mut settings = settings;
    settings.speech_language =
        speech_code(&settings.current_model_engine, &settings.speech_language).to_string();

    settings
}

pub(crate) fn load_own_parakeet_v3<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> bool {
    store
        .get("labs_own_parakeet_v3")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(crate) fn load_own_nano_metal<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) -> bool {
    store
        .get(crate::parakeet::nano_metal::FLAG)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(crate) fn load_parakeet_vocabulary_bias<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) -> bool {
    store
        .get("labs_parakeet_vocabulary_bias")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(super) fn spoken_languages<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    language: &str,
) -> Vec<String> {
    store
        .get("spoken_languages")
        .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
        .filter(|spoken| !spoken.is_empty())
        .map(|spoken| super::normalize_spoken_languages(spoken, language))
        .unwrap_or_default()
}

pub(super) fn load_polish_context<R: tauri::Runtime>(store: &tauri_plugin_store::Store<R>) -> bool {
    store
        .get("polish_context_enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

#[cfg(test)]
pub(super) fn save_polish_context<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
    enabled: bool,
) {
    store.set("polish_context_enabled", json!(enabled));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::settings::{persist_generic_settings, Settings};

    #[tokio::test]
    async fn own_parakeet_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_own_parakeet_v3);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_own_parakeet_v3");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_own_parakeet_v3);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_own_parakeet_v3(&store));
        store.set("labs_own_parakeet_v3", json!("true"));
        assert!(!load_own_parakeet_v3(&store));
        store.set("labs_own_parakeet_v3", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_own_parakeet_v3(&store));
    }

    #[tokio::test]
    async fn own_nano_metal_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_own_nano_metal);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_own_nano_metal");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_own_nano_metal);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_own_nano_metal(&store));
        store.set("labs_own_nano_metal", json!("true"));
        assert!(!load_own_nano_metal(&store));
        store.set("labs_own_nano_metal", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_own_nano_metal(&store));
    }

    #[tokio::test]
    async fn vocabulary_bias_defaults_off_and_generic_persistence_keeps_manual_opt_in() {
        let defaults = Settings::default();
        assert!(!defaults.labs_parakeet_vocabulary_bias);
        let mut old_payload = serde_json::to_value(defaults).unwrap();
        old_payload
            .as_object_mut()
            .unwrap()
            .remove("labs_parakeet_vocabulary_bias");
        let old_settings: Settings = serde_json::from_value(old_payload).unwrap();
        assert!(!old_settings.labs_parakeet_vocabulary_bias);

        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .disable_auto_save()
                .build()
                .unwrap();
        assert!(!load_parakeet_vocabulary_bias(&store));
        store.set("labs_parakeet_vocabulary_bias", json!("true"));
        assert!(!load_parakeet_vocabulary_bias(&store));
        store.set("labs_parakeet_vocabulary_bias", json!(true));
        persist_generic_settings(&store).await.unwrap();
        store.reload_ignore_defaults().unwrap();
        assert!(load_parakeet_vocabulary_bias(&store));
    }

    #[test]
    fn polish_context_defaults_on_and_round_trips_explicit_choices() {
        let dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let store =
            tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
                .build()
                .unwrap();
        assert!(load_polish_context(&store));
        store.set("polish_context_enabled", json!("invalid"));
        assert!(load_polish_context(&store));
        for enabled in [false, true] {
            save_polish_context(&store, enabled);
            store.save().unwrap();
            store.reload().unwrap();
            assert_eq!(load_polish_context(&store), enabled);
            assert_eq!(store.get("polish_context_enabled"), Some(json!(enabled)));
        }
    }
}
