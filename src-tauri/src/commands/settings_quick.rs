use super::settings_patch::{apply_settings_patch, SettingsPatch};
use crate::commands::recording_runtime::RecordingRuntime;
use tauri::AppHandle;

pub(crate) enum QuickSetting {
    Microphone(Option<String>),
    Language(String),
}

pub(crate) async fn save_quick_setting<R: RecordingRuntime>(
    app: &AppHandle<R>,
    change: QuickSetting,
) -> Result<(), String> {
    let is_language_change = matches!(change, QuickSetting::Language(_));
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    let nano_metal_was_serving = if is_language_change {
        use tauri::Manager;
        use tauri_plugin_store::StoreExt;
        app.try_state::<crate::parakeet::ParakeetManager>()
            .map(|parakeet| {
                let model = app
                    .store("settings")
                    .ok()
                    .and_then(|store| {
                        store
                            .get("current_model")
                            .and_then(|value| value.as_str().map(str::to_owned))
                    })
                    .unwrap_or_default();
                parakeet.nano_metal_serves(app, &model)
            })
            .unwrap_or(false)
    } else {
        false
    };
    let patch = match change {
        QuickSetting::Microphone(device) => SettingsPatch::microphone(device),
        QuickSetting::Language(language) => SettingsPatch::language(&language),
    };
    apply_settings_patch(app, patch, |app, before, after| {
        if before.speech_language != after.speech_language {
            crate::commands::engine_switch::remember(app, None);
        }
    })
    .await?;

    // Quick language changes bypass full `save_settings`, so mirror the Nano
    // Metal one-model-resident transition here whenever speech_language changes.
    #[cfg(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))]
    if is_language_change {
        use tauri::Manager;
        use tauri_plugin_store::StoreExt;
        if let Some(parakeet) = app.try_state::<crate::parakeet::ParakeetManager>() {
            let (current_model, current_engine) = app
                .store("settings")
                .ok()
                .map(|store| {
                    let model = store
                        .get("current_model")
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    let engine = store
                        .get("current_model_engine")
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    (model, engine)
                })
                .unwrap_or_default();
            if parakeet.nano_metal_serves(app, &current_model) {
                parakeet.unload_coreml_if_idle().await;
            } else {
                let released = parakeet.release_nano_metal().await;
                if released
                    && nano_metal_was_serving
                    && current_engine == "parakeet"
                    && !current_model.is_empty()
                {
                    if let Some(native) = R::native(app) {
                        crate::parakeet::preload::selected_in_background(
                            native.clone(),
                            current_model,
                        );
                    }
                }
            }
        }
    }
    let _ = is_language_change;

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
    use crate::commands::settings::{Settings, SETTINGS_NOT_SAVED, SETTINGS_SAVE_LOCK};
    use crate::remote::settings::RemoteSettings;
    use serde_json::json;
    use tauri::{async_runtime::Mutex, test::MockRuntime, Manager};
    use tauri_plugin_store::StoreExt;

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
            store.set("writing_settings", json!({ "tone": "careful" }));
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
            assert_eq!(
                store.get("writing_settings"),
                Some(json!({ "tone": "careful" }))
            );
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
    async fn a_delayed_provider_patch_preserves_later_mic_and_language_edits() {
        let dir = tempfile::tempdir().unwrap();
        let app = profile(&dir);
        let app = app.handle();
        let store = app.store("settings").unwrap();
        store.set("spoken_languages", json!(["en"]));
        save_quick_setting(app, QuickSetting::Microphone(None))
            .await
            .unwrap();
        for code in ["hi", "de"] {
            save_quick_setting(app, QuickSetting::Language(code.into()))
                .await
                .unwrap();
        }

        let delayed = Settings {
            current_model_engine: "deepgram".into(),
            current_model: "deepgram".into(),
            selected_microphone: Some("old".into()),
            speech_language: "en".into(),
            spoken_languages: vec!["en".into()],
            ..Settings::default()
        };
        let keys = vec![
            "current_model".to_string(),
            "current_model_engine".to_string(),
        ];
        let patch = SettingsPatch::from_settings(&delayed, Some(&keys));
        let mut effective = Settings {
            selected_microphone: store
                .get("selected_microphone")
                .and_then(|value| value.as_str().map(str::to_owned)),
            speech_language: store
                .get("speech_language")
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap(),
            spoken_languages: serde_json::from_value(store.get("spoken_languages").unwrap())
                .unwrap(),
            ..Settings::default()
        };
        patch.apply_to(&mut effective);

        assert_eq!(effective.current_model_engine, "deepgram");
        assert_eq!(effective.current_model, "deepgram");
        assert_eq!(effective.selected_microphone, None);
        assert_eq!(effective.speech_language, "de");
        assert_eq!(effective.spoken_languages, ["de", "hi", "en"]);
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
