//! Exercise the real pre-lock, projection, validation and commit phases without native UI.
use super::super::{
    recording_settings::MIGRATED, save_settings_with, settings_store, Settings, SETTINGS_NOT_SAVED,
    SETTINGS_SAVE_LOCK,
};
use crate::remote::settings::RemoteSettings;
use crate::trigger::policy::FAILING_COMMIT_SAVES;
use serde_json::{json, Value};
use tauri::{async_runtime::Mutex, test::MockRuntime, AppHandle, Manager};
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

async fn save(app: &AppHandle<MockRuntime>, settings: Settings, key: &str) -> Result<bool, String> {
    save_settings_with(
        app.clone(),
        settings,
        None,
        Some(vec![key.into()]),
        None,
        false,
    )
    .await
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn only_an_exact_profile_import_save_can_clear_a_separate_push_to_talk_key() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    store.set("ptt_hotkey", json!("Control+Shift+P"));
    store.save().unwrap();

    let keys = || Some(vec!["ptt_hotkey".into()]);
    let without_ptt = Settings::default();

    // Compatibility whole-object saves still treat an absent optional value as
    // "not changed"; profile Replace is the one exact portable-state writer.
    assert!(
        save_settings_with(app.clone(), without_ptt.clone(), None, keys(), None, false)
            .await
            .unwrap()
    );
    assert_eq!(store.get("ptt_hotkey"), Some(json!("Control+Shift+P")));

    assert!(
        save_settings_with(app.clone(), without_ptt, None, keys(), None, true)
            .await
            .unwrap()
    );
    assert!(store.get("ptt_hotkey").is_none());
    assert!(disk(&dir).get("ptt_hotkey").is_none());
}

fn disk(dir: &tempfile::TempDir) -> Value {
    serde_json::from_slice(&std::fs::read(dir.path().join("settings")).unwrap()).unwrap()
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn newer_off_blocks_a_queued_enable_even_when_both_snapshots_are_false() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let key = crate::ai::builtin::SETTING_KEY;
    let switch = |enabled| {
        save(
            app,
            Settings {
                builtin_polish_enabled: Some(enabled),
                ..Settings::default()
            },
            key,
        )
    };

    for initial in [true, false] {
        store.set(key, initial);
        let lock = SETTINGS_SAVE_LOCK.lock().await;
        let enable = switch(true);
        let off = switch(false);
        tokio::pin!(enable, off);
        assert!(futures_util::poll!(&mut enable).is_pending());
        assert!(futures_util::poll!(&mut off).is_pending());
        assert_eq!(store.get(key), Some(json!(false)));
        drop(lock);
        assert!(enable.await.unwrap());
        // The off save has not resumed. The older writer alone must preserve false.
        assert_eq!(store.get(key), Some(json!(false)));
        assert_eq!(disk(&dir)[key], false);
        assert!(off.await.unwrap());
        assert!(switch(true).await.unwrap());
        assert_eq!(store.get(key), Some(json!(true)));
    }
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn unrelated_save_preserves_the_port_set_by_start_sharing() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    store.set("sharing_port", 47842);
    let remote = app.state::<Mutex<RemoteSettings>>();
    remote.lock().await.server_config.port = 48999;
    assert_eq!(
        settings_store::snapshot(app, &store).sharing_port,
        Some(48999)
    );
    let stale = Settings {
        theme: "dark".into(),
        sharing_port: Some(47842),
        ..Settings::default()
    };
    assert!(save(app, stale, "theme").await.unwrap());
    assert_eq!(remote.lock().await.server_config.port, 48999);
    assert_eq!(disk(&dir)["theme"], "dark");
    assert_eq!(disk(&dir)["sharing_port"], 47842);
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn recording_migration_is_only_durable_with_a_successful_generic_save() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    store.set("save_recordings", false);
    store.save().unwrap();
    let unchanged = || {
        let saved = disk(&dir);
        for key in ["save_failed_recordings", MIGRATED] {
            assert!(store.get(key).is_none());
            assert!(saved.get(key).is_none());
        }
        assert_eq!(saved["save_recordings"], false);
    };
    let invalid = Settings {
        hotkey: "Escape".into(),
        ..Settings::default()
    };
    let error = save(app, invalid, "hotkey").await.unwrap_err();
    assert!(error.contains("Escape"), "{error}");
    unchanged();

    FAILING_COMMIT_SAVES.with(|left| left.set(1));
    let error = save(app, Settings::default(), "theme").await.unwrap_err();
    assert_eq!(error, SETTINGS_NOT_SAVED);
    unchanged();

    assert!(save(app, Settings::default(), "theme").await.unwrap());
    let saved = disk(&dir);
    assert_eq!(saved[MIGRATED], true);
    assert_eq!(saved["save_failed_recordings"], true);
    assert_eq!(saved["save_recordings"], false);
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn failed_immediate_polish_off_restores_previous_value_in_memory_and_on_later_saves() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let key = crate::ai::builtin::SETTING_KEY;

    // Case 1: validation failure restores true and a subsequent unrelated save keeps true.
    store.set(key, true);
    store.save().unwrap();
    let invalid_off = Settings {
        builtin_polish_enabled: Some(false),
        hotkey: "Escape".into(),
        ..Settings::default()
    };
    let err = save_settings_with(
        app.clone(),
        invalid_off,
        None,
        Some(vec![key.into(), "hotkey".into()]),
        None,
        false,
    )
    .await
    .unwrap_err();
    assert!(err.contains("Escape"), "{err}");
    assert_eq!(store.get(key), Some(json!(true)));
    assert!(save(
        app,
        Settings {
            theme: "dark".into(),
            ..Settings::default()
        },
        "theme"
    )
    .await
    .unwrap());
    assert_eq!(store.get(key), Some(json!(true)));
    assert_eq!(disk(&dir)[key], true);

    // Case 2: commit persistence failure restores true in memory.
    FAILING_COMMIT_SAVES.with(|left| left.set(1));
    let off = Settings {
        builtin_polish_enabled: Some(false),
        ..Settings::default()
    };
    let err = save(app, off.clone(), key).await.unwrap_err();
    assert_eq!(err, SETTINGS_NOT_SAVED);
    assert_eq!(store.get(key), Some(json!(true)));
    assert_eq!(disk(&dir)[key], true);

    // Case 3: previously absent key is deleted again when immediate off fails.
    store.delete(key);
    store.save().unwrap();
    FAILING_COMMIT_SAVES.with(|left| left.set(1));
    let err = save(app, off, key).await.unwrap_err();
    assert_eq!(err, SETTINGS_NOT_SAVED);
    assert!(store.get(key).is_none());
    assert!(disk(&dir).get(key).is_none());
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn overlapping_failing_immediate_polish_offs_restore_original_committed_value() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let key = crate::ai::builtin::SETTING_KEY;
    store.set(key, true);
    store.save().unwrap();

    let invalid_off = || {
        save_settings_with(
            app.clone(),
            Settings {
                builtin_polish_enabled: Some(false),
                hotkey: "Escape".into(),
                ..Settings::default()
            },
            None,
            Some(vec![key.into(), "hotkey".into()]),
            None,
            false,
        )
    };

    let lock = SETTINGS_SAVE_LOCK.lock().await;
    let first = invalid_off();
    let second = invalid_off();
    tokio::pin!(first, second);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    assert_eq!(store.get(key), Some(json!(false)));
    drop(lock);

    assert!(first.await.is_err());
    // While second is still in flight, false remains in effect.
    assert_eq!(store.get(key), Some(json!(false)));
    assert!(second.await.is_err());
    // After both fail, the original committed `true` is restored.
    assert_eq!(store.get(key), Some(json!(true)));
    assert_eq!(disk(&dir)[key], true);
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn failed_immediate_polish_off_restores_disk_if_concurrent_save_flushed_uncommitted_false() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let key = crate::ai::builtin::SETTING_KEY;
    store.set(key, true);
    store.save().unwrap();

    let lock = SETTINGS_SAVE_LOCK.lock().await;
    let theme_save = save(
        app,
        Settings {
            theme: "dark".into(),
            ..Settings::default()
        },
        "theme",
    );
    let invalid_off = save_settings_with(
        app.clone(),
        Settings {
            builtin_polish_enabled: Some(false),
            hotkey: "Escape".into(),
            ..Settings::default()
        },
        None,
        Some(vec![key.into(), "hotkey".into()]),
        None,
        false,
    );
    tokio::pin!(theme_save, invalid_off);
    assert!(futures_util::poll!(&mut theme_save).is_pending());
    assert!(futures_util::poll!(&mut invalid_off).is_pending());
    assert_eq!(store.get(key), Some(json!(false)));
    drop(lock);

    assert!(theme_save.await.unwrap());
    // Concurrent save flushed the uncommitted false to disk while invalid_off waited.
    assert_eq!(disk(&dir)[key], false);
    // Once invalid_off fails validation, both memory and disk restore true.
    assert!(invalid_off.await.is_err());
    assert_eq!(store.get(key), Some(json!(true)));
    assert_eq!(disk(&dir)[key], true);
    assert_eq!(disk(&dir)["theme"], "dark");
}

#[tokio::test]
#[serial_test::serial(settings_save_lock)]
async fn second_overlapping_failing_off_after_concurrent_flush_still_restores_disk() {
    let dir = tempfile::tempdir().unwrap();
    let app = profile(&dir);
    let app = app.handle();
    let store = app.store("settings").unwrap();
    let key = crate::ai::builtin::SETTING_KEY;
    store.set(key, true);
    store.save().unwrap();

    let invalid_off = || {
        save_settings_with(
            app.clone(),
            Settings {
                builtin_polish_enabled: Some(false),
                hotkey: "Escape".into(),
                ..Settings::default()
            },
            None,
            Some(vec![key.into(), "hotkey".into()]),
            None,
            false,
        )
    };

    // 1. Hold lock; start unrelated theme save and off-save A (gen 0).
    let lock = SETTINGS_SAVE_LOCK.lock().await;
    let theme_save = save(
        app,
        Settings {
            theme: "dark".into(),
            ..Settings::default()
        },
        "theme",
    );
    let off_a = invalid_off();
    tokio::pin!(theme_save, off_a);
    assert!(futures_util::poll!(&mut theme_save).is_pending());
    assert!(futures_util::poll!(&mut off_a).is_pending());
    assert_eq!(store.get(key), Some(json!(false)));
    drop(lock);

    // 2. Theme save flushes uncommitted false to disk (advances commit generation)
    // and passes the fair SETTINGS_SAVE_LOCK permit to the parked `off_a`.
    assert!(theme_save.await.unwrap());
    assert_eq!(disk(&dir)[key], false);

    // 3. While `off_a` holds the next permit (unpolled), `off_b` begins at the
    // post-flush generation and parks behind `off_a` on SETTINGS_SAVE_LOCK.
    let off_b = invalid_off();
    tokio::pin!(off_b);
    assert!(futures_util::poll!(&mut off_b).is_pending());

    // 4. Both A and B fail; group retains A's original commit generation so disk restores true.
    assert!(off_a.await.is_err());
    assert!(off_b.await.is_err());
    assert_eq!(store.get(key), Some(json!(true)));
    assert_eq!(disk(&dir)[key], true);
    assert_eq!(disk(&dir)["theme"], "dark");
}
