use super::super::Settings;
use super::*;
use crate::commands::updater::UPDATE_CHANNEL_EXPLICIT_KEY;
use crate::trigger::policy::{
    write_recording_keys_with_changes, BEFORE_COMMIT_SAVE, FAILING_COMMIT_SAVES,
};
use serde_json::{json, Value};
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
    assert!(!crate::settings_store::snapshot(app.handle(), &store).auto_router_v2_reroute_enabled);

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
    assert!(crate::settings_store::snapshot(app.handle(), &store).auto_router_v2_reroute_enabled);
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

#[test]
fn openai_realtime_streaming_defaults_off_and_round_trips() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    assert!(!Settings::default().openai_realtime_streaming);
    assert!(!crate::settings_store::snapshot(app.handle(), &store).openai_realtime_streaming);
    assert!(!crate::commands::settings::read_openai_realtime_streaming(
        app.handle()
    ));
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("openai_realtime_streaming");
    let restored: Settings = serde_json::from_value(old).unwrap();
    assert!(!restored.openai_realtime_streaming);

    let enabled = Settings {
        openai_realtime_streaming: true,
        ..Settings::default()
    };
    let keys = vec!["openai_realtime_streaming".to_string()];
    let patch = SettingsPatch::from_settings(&enabled, Some(&keys));
    let mut effective = Settings::default();
    patch.apply_to(&mut effective);
    let changes = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
    assert_eq!(changes.len(), 1);
    super::apply_store_changes(&store, changes);
    assert!(crate::settings_store::snapshot(app.handle(), &store).openai_realtime_streaming);
    assert!(crate::commands::settings::read_openai_realtime_streaming(
        app.handle()
    ));
}

#[test]
fn gemini_live_streaming_defaults_off_and_round_trips_independently() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    let key = crate::commands::settings::GEMINI_LIVE_STREAMING_KEY;
    let mut old = serde_json::to_value(Settings::default()).unwrap();
    old.as_object_mut().unwrap().remove(key);
    let restored: Settings = serde_json::from_value(old).unwrap();
    assert!(!restored.gemini_live_streaming);
    assert!(!crate::settings_store::snapshot(app.handle(), &store).gemini_live_streaming);
    for enabled in [true, false] {
        let settings = Settings {
            gemini_live_streaming: enabled,
            ..Settings::default()
        };
        let patch = SettingsPatch::from_settings(&settings, Some(&[key.to_owned()]));
        let mut effective = crate::settings_store::snapshot(app.handle(), &store);
        patch.apply_to(&mut effective);
        let changes = patch.store_changes(&store, &effective, &PatchWriteContext::quick());
        assert_eq!(changes.len(), 1);
        super::apply_store_changes(&store, changes);
        let saved = crate::settings_store::snapshot(app.handle(), &store);
        assert_eq!(saved.gemini_live_streaming, enabled);
        assert!(!saved.openai_realtime_streaming);
    }
}

#[test]
fn tinyasr_settings_round_trip_preserves_extra_speech_codes() {
    let (app, _root) = mock_app();
    let store = app.store("settings").unwrap();
    for code in ["bn", "ku", "ky", "or", "auto"] {
        let settings = Settings {
            current_model: "tinyasr".into(),
            current_model_engine: "tinyasr".into(),
            speech_language: code.into(),
            ..Default::default()
        };
        let patch = SettingsPatch::model_and_language(&settings);
        apply_store_changes(
            &store,
            patch.store_changes(&store, &settings, &PatchWriteContext::quick()),
        );
        let read = crate::commands::settings::settings_store::snapshot(app.handle(), &store);
        assert_eq!(read.speech_language, code);
        assert_eq!(read.current_model, "tinyasr");
        assert_eq!(read.current_model_engine, "tinyasr");
        let resolution = crate::menu::languages::resolve("tinyasr", "tinyasr", None, code);
        assert_eq!(resolution.used(), Some(code));
        let spoken = crate::commands::settings::normalize_spoken_languages(vec!["bn".into()], code);
        assert_eq!(spoken[0], if code == "auto" { "bn" } else { code });
    }
}
