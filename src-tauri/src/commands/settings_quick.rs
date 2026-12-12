use super::{
    normalize_spoken_languages, validate_language, Settings, SETTINGS_NOT_SAVED, SETTINGS_SAVE_LOCK,
};
use crate::commands::recording_runtime::RecordingRuntime;
use serde_json::json;
use tauri::{AppHandle, Emitter};
use tauri_plugin_store::{Store, StoreExt};

pub(super) fn spoken_languages<R: tauri::Runtime>(store: &Store<R>, language: &str) -> Vec<String> {
    store
        .get("spoken_languages")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
        .filter(|spoken| !spoken.is_empty())
        .map(|spoken| normalize_spoken_languages(spoken, language))
        .unwrap_or_default()
}

pub(super) fn preserve_unchanged<R: tauri::Runtime>(
    store: &Store<R>,
    settings: &mut Settings,
    keys: &[String],
    previous: &str,
) {
    if !keys.iter().any(|key| key == "selected_microphone") {
        settings.selected_microphone = store
            .get("selected_microphone")
            .and_then(|v| v.as_str().map(str::to_owned));
    }
    if !keys.iter().any(|key| key == "speech_language") {
        settings.speech_language = previous.to_owned();
    }
    if !keys.iter().any(|key| key == "spoken_languages") {
        settings.spoken_languages = spoken_languages(store, previous);
    }
}

pub(crate) enum QuickSetting {
    Microphone(Option<String>),
    Language(String),
}

pub(crate) async fn save_quick_setting<R: RecordingRuntime>(
    app: &AppHandle<R>,
    change: QuickSetting,
) -> Result<(), String> {
    let _guard = SETTINGS_SAVE_LOCK.lock().await;
    let store = app.store("settings").map_err(|_| SETTINGS_NOT_SAVED)?;
    let mut language_changed = false;
    let changes = match change {
        QuickSetting::Microphone(device) => vec![("selected_microphone", Some(json!(device)))],
        QuickSetting::Language(language) => {
            let language = validate_language(Some(&language));
            let previous = store
                .get("speech_language")
                .or_else(|| store.get("language"));
            let previous = previous.as_ref().and_then(|v| v.as_str()).unwrap_or("en");
            language_changed = previous != language;
            let mut changes = vec![
                ("speech_language", Some(json!(language))),
                ("language", Some(json!(language))),
            ];
            let spoken = spoken_languages(&store, previous);
            if !spoken.is_empty() {
                changes.push((
                    "spoken_languages",
                    Some(json!(normalize_spoken_languages(spoken, language))),
                ));
            }
            changes
        }
    };
    crate::trigger::policy::with_recording_keys_lock(|| store.save_changes(changes))
        .map_err(|_| SETTINGS_NOT_SAVED)?;
    crate::commands::audio::invalidate_recording_config_cache(app).await;
    if let Some(app) = R::native(app) {
        if language_changed {
            crate::commands::engine_switch::remember(app, None);
        }
        crate::menu::runtime::refresh(app);
    }
    let _ = app.emit("settings-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_stt::CloudProvider;
    use crate::commands::audio::{
        get_recording_config,
        route::{current_cloud, TakeRoute},
    };
    use crate::remote::settings::RemoteSettings;
    use tauri::{async_runtime::Mutex, test::MockRuntime, Manager};

    fn profile(dir: &tempfile::TempDir) -> tauri::App<MockRuntime> {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = dir.path().to_str().unwrap().into();
        tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(crate::AppState::new())
            .manage(Mutex::new(RemoteSettings::default()))
            .build(context)
            .unwrap()
    }

    async fn choose(app: &AppHandle<MockRuntime>, engine: &str, model: &str) {
        app.store("settings")
            .unwrap()
            .save_changes(vec![
                ("current_model_engine", Some(json!(engine))),
                ("current_model", Some(json!(model))),
            ])
            .unwrap();
        app.state::<Mutex<RemoteSettings>>()
            .lock()
            .await
            .direct_provider = CloudProvider::from_id(engine);
        crate::commands::audio::invalidate_recording_config_cache(app).await;
    }

    #[tokio::test]
    async fn a_quick_edit_waiting_for_a_source_save_only_changes_its_own_fields() {
        let dir = tempfile::tempdir().unwrap();
        let app = profile(&dir);
        let app = app.handle();
        let store = app.store("settings").unwrap();
        for (engine, model) in [
            ("whisper", ""),
            ("whisper", "small"),
            ("deepgram", "deepgram"),
        ] {
            choose(app, "soniox", "soniox").await;
            assert_eq!(
                get_recording_config(app).await.unwrap().current_engine,
                "soniox"
            );
            let saving = SETTINGS_SAVE_LOCK.lock().await;
            let mic = save_quick_setting(app, QuickSetting::Microphone(Some("fixture".into())));
            let language = save_quick_setting(app, QuickSetting::Language("de".into()));
            tokio::pin!(mic, language);
            assert!(futures_util::poll!(&mut mic).is_pending());
            assert!(futures_util::poll!(&mut language).is_pending());
            choose(app, engine, model).await;
            store.set("speech_language", "hi");
            store.set("spoken_languages", json!(["hi", "en"]));
            store.set("selected_microphone", "other");
            store.set("theme", "dark");
            drop(saving);
            mic.await.unwrap();
            assert_eq!(store.get("speech_language"), Some(json!("hi")));
            language.await.unwrap();
            assert_eq!(store.get("selected_microphone"), Some(json!("fixture")));
            assert_eq!(store.get("speech_language"), Some(json!("de")));
            assert_eq!(store.get("language"), Some(json!("de")));
            assert_eq!(
                store.get("spoken_languages"),
                Some(json!(["de", "hi", "en"]))
            );
            assert_eq!(store.get("theme"), Some(json!("dark")));
            let config = get_recording_config(app).await.unwrap();
            assert_eq!(
                (
                    config.current_engine.as_str(),
                    config.current_model.as_str()
                ),
                (engine, model)
            );
            assert!(TakeRoute::capture(app).admits(app, engine));
            assert!(!current_cloud(app, CloudProvider::Soniox));
            assert_eq!(
                current_cloud(app, CloudProvider::Deepgram),
                engine == "deepgram"
            );
        }
    }

    #[tokio::test]
    async fn a_delayed_provider_save_preserves_later_mic_and_language_edits() {
        let dir = tempfile::tempdir().unwrap();
        let app = profile(&dir);
        let app = app.handle();
        let store = app.store("settings").unwrap();
        let mut delayed = Settings {
            current_model_engine: "deepgram".into(),
            current_model: "deepgram".into(),
            selected_microphone: Some("old".into()),
            spoken_languages: vec!["en".into()],
            ..Settings::default()
        };
        store.set("spoken_languages", json!(["en"]));
        save_quick_setting(app, QuickSetting::Microphone(None))
            .await
            .unwrap();
        for code in ["hi", "de"] {
            save_quick_setting(app, QuickSetting::Language(code.into()))
                .await
                .unwrap();
        }
        preserve_unchanged(
            &store,
            &mut delayed,
            &["current_model".into(), "current_model_engine".into()],
            "de",
        );
        assert_eq!(delayed.current_model_engine, "deepgram");
        assert_eq!(delayed.selected_microphone, None);
        assert_eq!(delayed.speech_language, "de");
        assert_eq!(delayed.spoken_languages, ["de", "hi", "en"]);
    }

    #[tokio::test]
    async fn failed_quick_edits_do_not_stage_a_change_or_restore_a_previous_cloud() {
        let dir = tempfile::tempdir().unwrap();
        let app = profile(&dir);
        let app = app.handle();
        let store = app.store("settings").unwrap();
        choose(app, "whisper", "small").await;
        let path = app.path().app_data_dir().unwrap().join("settings");
        assert!(path.starts_with(dir.path()) && path.is_file());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let before = store.entries();
        for edit in [
            QuickSetting::Language("de".into()),
            QuickSetting::Microphone(Some("fixture".into())),
        ] {
            assert_eq!(
                save_quick_setting(app, edit).await.unwrap_err(),
                SETTINGS_NOT_SAVED
            );
            assert_eq!(store.entries(), before);
            assert!(TakeRoute::capture(app).admits(app, "whisper"));
        }
    }
}
