use super::*;

#[tokio::test]
async fn reset_cannot_clear_settings_inside_a_shortcut_rollback() {
    use crate::cloud_stt::CloudProvider;
    use std::sync::mpsc;

    let remote = tauri::async_runtime::Mutex::new(RemoteSettings {
        direct_provider: Some(CloudProvider::Deepgram),
        ..Default::default()
    });
    let (ready, entered) = mpsc::channel();
    let (cleared, observed) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        crate::trigger::policy::with_recording_keys_lock(|| {
            ready.send(()).unwrap();
            observed.recv_timeout(Duration::from_millis(100))
        })
    });
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let saved = commit_settings_reset(Some(&remote), || {
        let _ = cleared.send(());
        true
    })
    .await;
    assert!(saved);
    assert_eq!(writer.join().unwrap(), Err(mpsc::RecvTimeoutError::Timeout));
    assert_eq!(remote.try_lock().unwrap().direct_provider, None);
}

#[tokio::test]
async fn reset_remote_state_clears_saved_network_profile_and_memory() {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(tauri::async_runtime::Mutex::new(RemoteSettings::default()))
        .manage(tauri::async_runtime::Mutex::new(
            crate::remote::lifecycle::RemoteServerManager::new(),
        ))
        .build(context)
        .unwrap();

    let mut settings = RemoteSettings {
        server_config: crate::remote::server::RemoteServerConfig {
            enabled: true,
            password: Some("unit-test-placeholder-not-a-credential".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let connection = settings.add_connection(
        "192.168.1.20".to_string(),
        47842,
        Some("unit-test-placeholder-not-a-credential".to_string()),
        Some("Office".to_string()),
        Some("large-v3".to_string()),
    );
    settings.set_active_connection(Some(connection.id)).unwrap();
    let store = app.store("voicetypr-store.json").unwrap();
    store.set("remote_settings", serde_json::to_value(&settings).unwrap());
    store.save().unwrap();
    *app.state::<tauri::async_runtime::Mutex<RemoteSettings>>()
        .lock()
        .await = settings;

    crate::commands::remote::reset_remote_state(app.handle())
        .await
        .unwrap();

    let remote_settings = app.state::<tauri::async_runtime::Mutex<RemoteSettings>>();
    let memory = remote_settings.lock().await;
    assert_eq!(memory.server_config, Default::default());
    assert!(memory.saved_connections.is_empty());
    assert!(memory.active_connection_id.is_none());
    assert!(!memory.sharing_was_active);
    drop(memory);

    let store = app.store("voicetypr-store.json").unwrap();
    assert!(store.get("remote_settings").is_none());
}

#[tokio::test]
async fn reset_remote_state_recovers_corrupt_store_file() {
    let root = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(tauri::async_runtime::Mutex::new(RemoteSettings::default()))
        .manage(tauri::async_runtime::Mutex::new(
            crate::remote::lifecycle::RemoteServerManager::new(),
        ))
        .build(context)
        .unwrap();

    let path =
        tauri_plugin_store::resolve_store_path(app.handle(), "voicetypr-store.json").unwrap();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, b"{not valid json").unwrap();
    let (corrupt, _) = crate::commands::remote::remote_store::read(app.handle());
    assert_eq!(
        corrupt.route_store,
        crate::remote::settings::RouteStore::Unconfirmed
    );

    crate::commands::remote::reset_remote_state(app.handle())
        .await
        .unwrap();
    let (reloaded, _) = crate::commands::remote::remote_store::read(app.handle());
    assert_eq!(
        reloaded.route_store,
        crate::remote::settings::RouteStore::Ready
    );
    assert_eq!(reloaded.server_config, Default::default());
    assert!(reloaded.saved_connections.is_empty());
}

#[test]
fn reset_succeeds_with_permission_cleanup_warnings() {
    let warnings = vec!["Could not reset system permissions".to_string()];
    let cleared_items = vec!["Settings store".to_string()];
    let result = ResetResult::new(Vec::new(), warnings.clone(), cleared_items.clone());

    assert!(result.success);
    assert!(result.errors.is_empty());
    assert_eq!(result.warnings, warnings);
    assert_eq!(result.cleared_items, cleared_items);
}

#[test]
fn reset_data_errors_still_fail_even_with_warnings() {
    let errors = vec!["Failed to save cleared Settings store".to_string()];
    let warnings = vec!["Could not reset system permissions".to_string()];
    let result = ResetResult::new(errors.clone(), warnings.clone(), Vec::new());

    assert!(!result.success);
    assert_eq!(result.errors, errors);
    assert_eq!(result.warnings, warnings);
}

#[cfg(unix)]
fn assert_preflight_preserves_stores_and_audio(invalid: &str, alias: bool) {
    let temp = tempfile::tempdir().unwrap();
    let identifier = "com.ideaplexa.voicetypr.dev";
    let base = temp.path().join("data");
    let data = base.join(identifier);
    let cache = temp.path().join("cache").join(identifier);
    let os_temp = temp.path().join("temp");
    let external = temp.path().join("other-app");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&os_temp).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let stores: Vec<_> = ["settings", "transcriptions"]
        .into_iter()
        .map(|name| {
            let path = data.join("stores").join(name);
            let store = tauri_plugin_store::StoreBuilder::new(app.handle(), &path)
                .build()
                .unwrap();
            store.set("keep", serde_json::json!(name));
            store.save().unwrap();
            let original = std::fs::read(&path).unwrap();
            (store, path, original, name)
        })
        .collect();
    let audio_files = [
        data.join(if invalid == "recordings" {
            "recovery/saved.wav"
        } else {
            "recordings/saved.wav"
        }),
        data.join(if invalid == "captures" {
            "recovery/recording.wav"
        } else {
            "captures/live/recording.wav"
        }),
        external.join("recording.wav"),
        os_temp
            .join(identifier)
            .join(format!("voicetypr-audio-{}.wav", uuid::Uuid::new_v4())),
    ];
    for path in &audio_files {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"keep audio").unwrap();
    }
    let invalid = if invalid == "temp" {
        let path = os_temp.join(identifier);
        std::fs::remove_file(&audio_files[3]).unwrap();
        std::fs::remove_dir(&path).unwrap();
        path
    } else {
        data.join(invalid)
    };
    std::fs::create_dir_all(invalid.parent().unwrap()).unwrap();
    if alias {
        std::os::unix::fs::symlink(&external, &invalid).unwrap();
    } else {
        std::fs::write(&invalid, b"not a directory").unwrap();
    }
    let mut directories: Vec<_> = app_data_directories_to_clear(&data)
        .into_iter()
        .map(|(path, item)| (path, item, base.clone()))
        .collect();
    directories.push((
        cache.clone(),
        "Cache directory",
        cache.parent().unwrap().into(),
    ));
    let audio = AudioResetPlan::new(data.clone(), os_temp.join(identifier));
    let result = preflight_reset(&[data, cache], identifier, &[], &directories, &audio);
    assert!(result.is_err());
    for (store, path, original, name) in stores {
        assert_eq!(store.get("keep"), Some(serde_json::json!(name)));
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
    for path in audio_files {
        // The temp fixture was replaced by the invalid root itself.
        if invalid == os_temp.join(identifier) && path.parent() == Some(invalid.as_path()) {
            continue;
        }
        assert_eq!(std::fs::read(path).unwrap(), b"keep audio");
    }
}

#[cfg(unix)]
#[test]
fn reset_preflight_rejects_symlinked_models_without_mutating_stores_or_audio() {
    assert_preflight_preserves_stores_and_audio("models", true);
}

#[cfg(unix)]
#[test]
fn reset_preflight_rejects_symlinked_audio_without_mutating_stores_or_audio() {
    for path in [
        "recordings",
        "recovery",
        "captures",
        "cli-recordings",
        "captures/abandoned",
        "temp",
    ] {
        assert_preflight_preserves_stores_and_audio(path, true);
    }
}

#[cfg(unix)]
#[test]
fn reset_preflight_rejects_unresolvable_targets_without_mutating_stores_or_audio() {
    assert_preflight_preserves_stores_and_audio("models", false);
    assert_preflight_preserves_stores_and_audio("recovery", false);
}

#[test]
fn reset_preflight_skips_missing_targets() {
    let temp = tempfile::tempdir().unwrap();
    let identifier = "com.ideaplexa.voicetypr.dev";
    let data = temp.path().join("data").join(identifier);
    let directories: Vec<_> = app_data_directories_to_clear(&data)
        .into_iter()
        .map(|(path, item)| (path, item, data.parent().unwrap().into()))
        .collect();
    let os_temp = temp.path().join("temp");
    let audio = AudioResetPlan::new(data.clone(), os_temp.join(identifier));
    assert!(preflight_reset(&[data], identifier, &[], &directories, &audio).is_ok());
}

#[test]
fn reset_deletion_plan_preserves_secure_storage_and_shared_caches() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for identifier in ["com.ideaplexa.voicetypr", "com.ideaplexa.voicetypr.dev"] {
        let data = home.join("Library/Application Support").join(identifier);
        let mut deletions = app_data_directories_to_clear(&data).to_vec();
        assert_eq!(deletions.len(), 4);
        deletions.push((
            home.join("Library/Caches").join(identifier),
            "Cache directory",
        ));
        deletions.extend(macos_directories_to_clear(home, identifier));
        let local = home.join("AppData/Local").join(identifier);
        deletions.extend(windows_directories_to_clear(&local));
        for (path, _) in deletions {
            let root = path
                .ancestors()
                .find(|p| p.file_name().is_some_and(|name| name == identifier))
                .unwrap();
            assert!(reset_directory::validate(&path, identifier, root.parent().unwrap()).is_ok());
            for preserved in [
                data.join("secure.dat"),
                data.join("recordings"),
                home.join("Library/Application Support/FluidAudio"),
                home.join("Library/Caches/FluidAudio"),
                home.join("Library/Caches/other-app"),
                home.join("AppData/Local/other-app"),
            ] {
                assert!(!preserved.starts_with(&path));
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn system_reset_commands_have_no_interactive_stdin() {
    assert!(reset_system_command("/usr/bin/true", &[]).await.unwrap());
    assert!(!reset_system_command("/usr/bin/false", &[]).await.unwrap());
    assert_eq!(
        reset_system_command("/bin/sleep", &["30"]).await,
        Err("System reset command timed out".into())
    );
}
