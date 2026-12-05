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

fn leftovers(dir: &std::path::Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().ends_with(".tmp"))
        .collect()
}

#[cfg(unix)]
#[test]
fn a_failed_settings_write_leaves_the_previous_file_intact() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("store");
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("settings");
    let store = store_at(&path);
    store.set("hotkey", json!("Control+Space"));
    store.save().unwrap();
    let before = std::fs::read(&path).unwrap();

    // The file stays writable, but nothing new can be created beside it.
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    store.set("hotkey", json!("Alt+Space"));
    let saved = store.save();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(saved.is_err());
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
    assert!(leftovers(dir.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_save_keeps_the_files_permissions_and_its_symlink() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real-settings");
    std::fs::write(&target, "{}").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    let link = dir.path().join("settings");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let store = store_at(&link);
    store.set("hotkey", json!("Alt+Space"));
    store.save().unwrap();

    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], json!("Alt+Space"));
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(leftovers(dir.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_store_behind_a_dangling_relative_symlink_saves_into_its_target() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    let link = dir.path().join("settings");
    std::os::unix::fs::symlink("real/settings.json", &link).unwrap();

    let store = store_at(&link);
    store.set("hotkey", json!("Alt+Space"));
    store.save().unwrap();

    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    let target = dir.path().join("real").join("settings.json");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], json!("Alt+Space"));
    assert!(leftovers(&dir.path().join("real")).is_empty());
}

#[test]
fn a_save_never_touches_a_temp_file_it_did_not_create() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    // Every name this process's first saves could pick is already taken.
    let taken: Vec<_> = (0..2000)
        .map(|n| {
            dir.path()
                .join(format!(".settings.{}.{n}.tmp", std::process::id()))
        })
        .collect();
    for candidate in &taken {
        std::fs::write(candidate, "theirs").unwrap();
    }

    let store = store_at(&path);
    store.set("hotkey", json!("Alt+Space"));
    store.save().unwrap();

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], json!("Alt+Space"));
    for candidate in &taken {
        assert_eq!(std::fs::read(candidate).unwrap(), b"theirs");
    }
    assert_eq!(leftovers(dir.path()).len(), taken.len());
}

#[cfg(windows)]
#[test]
fn a_save_waits_out_a_brief_handle_that_blocks_replacing_the_file() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings");
    let store = store_at(&path);
    store.set("hotkey", json!("Control+Space"));
    store.save().unwrap();

    // Like a scanner: reads and writes are shared, replacing the file is not.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&path)
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        drop(handle);
    });
    store.set("hotkey", json!("Alt+Space"));
    let saved = store.save();
    release.join().unwrap();

    saved.unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["hotkey"], json!("Alt+Space"));
    assert!(leftovers(dir.path()).is_empty());
}
