use serde_json::json;

fn store_at(
    path: &std::path::Path,
) -> std::sync::Arc<tauri_plugin_store::Store<tauri::test::MockRuntime>> {
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    tauri_plugin_store::StoreBuilder::new(app.handle(), path)
        .disable_auto_save()
        .build()
        .unwrap()
}

#[test]
fn a_failed_settings_write_leaves_the_previous_file_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    let store = store_at(&path);
    store.set("hotkey", json!("Control+Space"));
    store.save().unwrap();
    let before = std::fs::read(&path).unwrap();

    // The write cannot complete: its temp file's place is taken by a folder.
    std::fs::create_dir(dir.path().join("settings.tmp")).unwrap();
    store.set("hotkey", json!("Alt+Space"));

    assert!(store.save().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_settings_save_replaces_the_file_and_leaves_no_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    let store = store_at(&path);
    store.set("hotkey", json!("Control+Space"));
    store.save().unwrap();
    store.set("hotkey", json!("Alt+Space"));
    store.save().unwrap();

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], json!("Alt+Space"));
    assert!(!dir.path().join("settings.tmp").exists());
}
